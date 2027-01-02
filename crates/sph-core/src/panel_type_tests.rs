use super::*;
use crate::acoustics::{describe_surface, object_absorption_in, object_absorption_on, simulate, Scene, SimOptions};
use crate::acoustics::{Surface, WALLS};
use crate::floor_covering::FloorCovering;
use crate::planner::{analyze, LayoutPreset, Liveliness, ObjectKind};
use crate::room::{ModalModel, RoomDims};
use crate::treatment::{
    apply_modal_damping, apply_modal_damping_typed, exposed_and_covered_areas, lf_alpha, lf_alpha_typed, material_of,
    treatment_box, PANEL_10_MAT,
};
use std::f64::consts::PI;
use std::sync::atomic::AtomicBool;

/// A 10 cm panel, 60 cm wide and 1.2 m tall, flush with the left wall.
fn left_wall_panel(panel_type: Option<u32>) -> RoomObject {
    RoomObject { panel_type, ..RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60) }
}

fn room() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

/// A bare stereo room with `objects` and `types`.
fn layout_with(objects: Vec<RoomObject>, types: Vec<PanelType>) -> Layout {
    let mut lay = Layout::preset(room(), LayoutPreset::Stereo);
    lay.rt60_s = Liveliness::Bare.rt60_s();
    lay.objects = objects;
    lay.panel_types = types;
    lay
}

/// `lay` as it comes back from a file (reading a file can move a number by its last digit).
fn reloaded(lay: &Layout) -> Layout {
    serde_json::from_str(&serde_json::to_string(lay).unwrap()).unwrap()
}

#[test]
fn octave_values_and_the_bass_curve_follow_the_typed_points() {
    let t = report_type(1);
    assert!(t.is_valid());
    // Each octave: the mean of its centre and the third-octaves either side, as typed.
    let typed = t.octave_alpha_typed().unwrap();
    let by_hand = [
        (0.57 + 0.64 + 0.84) / 3.0,
        (1.08 + 1.19 + 1.22) / 3.0,
        (1.24 + 1.24 + 1.12) / 3.0,
        (1.15 + 1.09 + 1.07) / 3.0,
        (1.07 + 1.03 + 1.05) / 3.0,
        (1.04 + 1.04 + 1.04) / 3.0,
    ];
    for (a, b) in typed.iter().zip(by_hand) {
        assert!((a - b).abs() < 1e-12, "{typed:?}");
    }
    assert!((typed[0] - 0.683).abs() < 5e-4, "{}", typed[0]);
    // The calculations count at most 0.99.
    let used = t.octave_alpha().unwrap();
    assert!((used[0] - typed[0]).abs() < 1e-12);
    assert_eq!(used[1..], [PANEL_TYPE_ALPHA_LIMIT; 5]);

    // The bass curve goes through the points, straight on a log-frequency axis between them,
    // and falls as f² below the lowest.
    assert!((t.bass_alpha(63.0) - 0.14).abs() < 1e-12);
    assert!((t.bass_alpha(50.0) - 0.09).abs() < 1e-12);
    assert!((t.bass_alpha(40.0) - 0.0576).abs() < 1e-12);
    assert!((t.bass_alpha(25.0) - 0.0225).abs() < 1e-12);
    let mid = (100.0_f64 * 125.0).sqrt();
    assert!((t.bass_alpha(mid) - 0.5 * (0.57 + 0.64)).abs() < 1e-12);
    assert!((t.bass_alpha(160.0) - 0.84).abs() < 1e-12);
    assert_eq!(t.bass_alpha(250.0), PANEL_TYPE_ALPHA_LIMIT);
    assert_eq!(t.bass_alpha(600.0), PANEL_TYPE_ALPHA_LIMIT);
    assert_eq!(t.bass_alpha(0.0), 0.0);
    assert_eq!(t.bass_alpha(f64::NAN), 0.0);
}

#[test]
fn a_type_with_only_the_octave_centres_uses_them_as_they_are() {
    let t = PanelType::new(3, "Octaves", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8]);
    assert!(t.is_valid());
    assert_eq!(t.octave_alpha_typed(), Some([0.2, 0.5, 0.8, 0.9, 0.85, 0.8]));
    // One neighbour entered: the mean of the two.
    let mut one = t.clone();
    assert!(one.set_point(5, Some(0.4)));
    let o = one.octave_alpha_typed().unwrap();
    assert!((o[0] - 0.3).abs() < 1e-12 && (o[1] - 0.5).abs() < 1e-12, "{o:?}");
    // Below 125 Hz: 0.2·(f/125)²; between centres a straight line in log-frequency; level
    // above the highest point.
    assert!((t.bass_alpha(62.5) - 0.05).abs() < 1e-12);
    assert!((t.bass_alpha((125.0_f64 * 250.0).sqrt()) - 0.35).abs() < 1e-12);
    assert!((t.bass_alpha(8000.0) - 0.8).abs() < 1e-12);
}

#[test]
fn points_are_refused_when_out_of_range_or_required() {
    let mut t = report_type(1);
    assert!(PanelType::is_required(4) && !PanelType::is_required(3));
    assert_eq!(PANEL_TYPE_OCTAVE_POINTS.map(|i| PANEL_TYPE_HZ[i]), crate::acoustics::BANDS_HZ);
    let before = t.clone();
    for bad in [Some(-0.01), Some(1.51), Some(f64::NAN), Some(f64::INFINITY)] {
        assert!(!t.set_point(4, bad), "{bad:?}");
    }
    assert!(!t.set_point(4, None), "an octave centre cannot be blank");
    assert!(!t.set_point(PANEL_TYPE_POINTS, Some(0.5)));
    assert_eq!(t, before);
    assert!(t.set_point(3, None) && t.set_point(4, Some(1.5)) && t.set_point(0, Some(0.0)));
    assert_eq!((t.alpha[3], t.alpha[4], t.alpha[0]), (None, Some(1.5), Some(0.0)));
    assert!(t.is_valid());

    // Field text: blank, a decimal point or comma, and what is refused.
    assert_eq!(PanelType::parse_point(""), Ok(None));
    assert_eq!(PanelType::parse_point("  "), Ok(None));
    assert_eq!(PanelType::parse_point("0.57"), Ok(Some(0.57)));
    assert_eq!(PanelType::parse_point(" 1,24 "), Ok(Some(1.24)));
    assert_eq!(PanelType::parse_point("1.5"), Ok(Some(1.5)));
    // Minus zero is zero: stored and shown without a sign.
    for zero in ["-0", "-0.0", "-0,00"] {
        let a = PanelType::parse_point(zero).unwrap().unwrap();
        assert!(a == 0.0 && a.is_sign_positive(), "{zero}");
    }
    assert!(t.set_point(0, Some(-0.0)) && t.alpha[0].is_some_and(|a| a.is_sign_positive()));
    for bad in ["abc", "1.51", "-0.1", "0.5.1", "nan", "inf", "1e400"] {
        assert_eq!(PanelType::parse_point(bad), Err(NotAnAlpha), "{bad}");
    }

    // Not valid: no id, a blank octave centre, a value out of range.
    assert!(!PanelType { id: 0, ..report_type(1) }.is_valid());
    let mut blank = report_type(1);
    blank.alpha[10] = None;
    assert!(!blank.is_valid() && blank.octave_alpha().is_none());
    let mut high = report_type(1);
    high.alpha[2] = Some(2.0);
    assert!(!high.is_valid());
}

#[test]
fn a_layout_that_uses_no_panel_type_is_saved_and_loaded_as_before() {
    // A layout saved before panel types existed: no key for them anywhere.
    let mut lay = layout_with(vec![left_wall_panel(None), RoomObject::new(ObjectKind::Soffit, 0.21, 0.21)], vec![]);
    let sofa = lay.new_object(ObjectKind::Sofa);
    lay.objects.push(sofa);
    let lay = reloaded(&lay);
    let old = serde_json::to_string(&lay).unwrap();
    assert!(!old.contains("panel_type"), "{old}");
    let loaded: Layout = serde_json::from_str(&old).unwrap();
    assert_eq!(loaded, lay);
    assert!(loaded.panel_types.is_empty() && loaded.objects.iter().all(|o| o.panel_type.is_none()));
    assert_eq!(serde_json::to_string(&loaded).unwrap(), old);
    assert_eq!(serde_json::to_string_pretty(&loaded).unwrap(), serde_json::to_string_pretty(&lay).unwrap());
    // Making it safe to use changes nothing either.
    let mut safe = loaded.clone();
    safe.clamp_into_room();
    assert_eq!(serde_json::to_string(&safe).unwrap(), old);
}

#[test]
fn panel_types_are_saved_with_the_layout() {
    let mut lay = layout_with(vec![left_wall_panel(Some(7))], vec![report_type(7)]);
    lay.panel_types.push(PanelType::new(8, "Octaves", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8]));
    let lay = reloaded(&lay);
    let json = serde_json::to_string(&lay).unwrap();
    assert!(json.contains(r#""panel_type":7"#), "{json}");
    assert!(json.contains(r#""panel_types":[{"id":7,"name":"Report","points":[[50.0,0.09],[63.0,0.14],"#), "{json}");
    // Blank frequencies are left out.
    assert!(json.contains(r#"{"id":8,"name":"Octaves","points":[[125.0,0.2],[250.0,0.5],"#), "{json}");
    let loaded: Layout = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded, lay);
    let mut safe = loaded.clone();
    safe.clamp_into_room();
    assert_eq!(safe.panel_types, lay.panel_types);
    assert_eq!(safe.objects[0].panel_type, Some(7));
}

#[test]
fn a_damaged_file_loads_with_bad_types_and_references_dropped() {
    let mut lay = layout_with(
        vec![left_wall_panel(Some(1)), left_wall_panel(Some(2)), left_wall_panel(Some(9))],
        vec![report_type(1)],
    );
    lay.objects.push(RoomObject { panel_type: Some(1), ..RoomObject::new(ObjectKind::Sofa, 2.0, 4.0) });
    let mut value = serde_json::to_value(&lay).unwrap();
    let types = value["panel_types"].as_array_mut().unwrap();
    // No 500 Hz value; a second type 1; a frequency that is not on the list and a value out of
    // range; a type with nothing but a name.
    types.push(serde_json::json!({"id": 2, "name": "Half", "points": [[125.0, 0.2], [250.0, 0.5]]}));
    types.push(serde_json::json!({"id": 1, "name": "Again", "points": [[125.0, 0.2]]}));
    types.push(serde_json::json!({"id": 3, "name": "Odd", "points":
        [[125, 0.2], [250, 0.5], [500, 0.8], [1000, 0.9], [2000, 7.0], [4000, 0.8], [140, 0.3], [0, 0.3], [-125, 0.3]]}));
    types.push(serde_json::json!({"name": "Empty"}));
    let mut loaded: Layout = serde_json::from_value(value).unwrap();
    assert_eq!(loaded.panel_types.len(), 5);
    // Before it is made safe, a missing or unusable type already counts as none.
    assert!(loaded.panel_type_of(&loaded.objects[0]).is_some());
    assert!((1..4).all(|k| loaded.panel_type_of(&loaded.objects[k]).is_none()));
    loaded.clamp_into_room();
    assert_eq!(loaded.panel_types.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(loaded.panel_types[0], report_type(1));
    let odd = &loaded.panel_types[1];
    assert_eq!(odd.alpha.iter().flatten().count(), 6);
    assert_eq!(odd.alpha[16], Some(PANEL_TYPE_ALPHA_RANGE.1));
    assert_eq!(loaded.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [Some(1), None, None, None]);
}

/// `lay` as JSON text, with `"panel_types"` and the type reference of its first object replaced.
fn hand_edited(lay: &Layout, panel_types: &str, reference: &str) -> String {
    let mut value = serde_json::to_value(lay).unwrap();
    value["panel_types"] = serde_json::from_str(panel_types).unwrap();
    value["objects"][0]["panel_type"] = serde_json::from_str(reference).unwrap();
    serde_json::to_string(&value).unwrap()
}

#[test]
fn a_wrongly_typed_id_or_reference_drops_the_type_not_the_file() {
    let lay = layout_with(vec![left_wall_panel(None), left_wall_panel(Some(1))], vec![]);
    let octaves = "[[125,0.2],[250,0.5],[500,0.8],[1000,0.9],[2000,0.85],[4000,0.8]]";
    let good = format!(r#"{{"id":1,"name":"Good","points":{octaves}}}"#);
    let bad_ids = ["-1", "0", "2.5", "1e12", "4294967297", "\"2\"", "true", "null", "[2]", "{\"n\":2}"];
    for id in bad_ids {
        // The bad value as the id of a second type, and as the reference of the first object.
        let types = format!(r#"[{good},{{"id":{id},"name":"Bad","points":{octaves}}}]"#);
        let mut loaded: Layout =
            serde_json::from_str(&hand_edited(&lay, &types, id)).unwrap_or_else(|e| panic!("id {id}: {e}"));
        assert_eq!(loaded.objects[0].panel_type, None, "id {id}");
        assert_eq!(loaded.room, lay.room);
        assert_eq!(loaded.speakers, lay.speakers);
        loaded.clamp_into_room();
        assert_eq!(loaded.panel_types.iter().map(|t| t.label()).collect::<Vec<_>>(), ["Good"], "id {id}");
        assert_eq!(loaded.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [None, Some(1)], "id {id}");
    }
    // A whole number written with a decimal point is still that number.
    let types = format!(r#"[{good},{{"id":2.0,"name":"Two","points":{octaves}}}]"#);
    let mut loaded: Layout = serde_json::from_str(&hand_edited(&lay, &types, "2.0")).unwrap();
    loaded.clamp_into_room();
    assert_eq!(loaded.panel_types.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(loaded.objects[0].panel_type, Some(2));
}

#[test]
fn a_wrongly_typed_name_entry_or_list_of_panel_types_does_not_fail_the_file() {
    let lay = layout_with(vec![left_wall_panel(Some(1)), left_wall_panel(Some(2))], vec![]);
    let octaves = "[[125,0.2],[250,0.5],[500,0.8],[1000,0.9],[2000,0.85],[4000,0.8]]";
    let good = format!(r#"{{"id":1,"name":"Good","points":{octaves}}}"#);
    // A name that is not text: the type is kept, with no name.
    for name in ["5", "null", "true", "[\"A\"]", "{\"en\":\"A\"}"] {
        let types = format!(r#"[{good},{{"id":2,"name":{name},"points":{octaves}}}]"#);
        let mut loaded: Layout =
            serde_json::from_str(&hand_edited(&lay, &types, "1")).unwrap_or_else(|e| panic!("name {name}: {e}"));
        loaded.clamp_into_room();
        let labels: Vec<_> = loaded.panel_types.iter().map(|t| t.label()).collect();
        assert_eq!(labels, ["Good", "Panel type 2"], "name {name}");
        assert_eq!(loaded.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [Some(1), Some(2)]);
    }
    // An entry that is not an object is left out; the types around it are kept.
    for entry in ["null", "7", "\"Good\"", "true", "[]", "[2,\"B\",[[125,0.2]]]"] {
        let types = format!(r#"[{entry},{good},{entry}]"#);
        let mut loaded: Layout =
            serde_json::from_str(&hand_edited(&lay, &types, "1")).unwrap_or_else(|e| panic!("entry {entry}: {e}"));
        assert_eq!(loaded.panel_types, [PanelType::new(1, "Good", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8])], "entry {entry}");
        loaded.clamp_into_room();
        assert_eq!(loaded.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [Some(1), None], "entry {entry}");
    }
    // Panel types that are not a list at all: no panel types, and the rest of the room is kept.
    for types in ["null", "3", "\"none\"", "false", r#"{"id":1,"name":"Good","points":[]}"#] {
        let mut loaded: Layout =
            serde_json::from_str(&hand_edited(&lay, types, "1")).unwrap_or_else(|e| panic!("types {types}: {e}"));
        assert!(loaded.panel_types.is_empty(), "types {types}");
        assert_eq!((loaded.room, &loaded.speakers, loaded.objects.len()), (lay.room, &lay.speakers, 2));
        loaded.clamp_into_room();
        assert!(loaded.objects.iter().all(|o| o.panel_type.is_none()), "types {types}");
    }
    // The same when the file is read as a value first, as the app reads it.
    let value: serde_json::Value = serde_json::from_str(&hand_edited(&lay, &format!("[null,{good}]"), "1")).unwrap();
    let loaded: Layout = serde_json::from_value(value).unwrap();
    assert_eq!(loaded.panel_types.len(), 1);
}

#[test]
fn a_point_that_is_not_two_numbers_is_skipped() {
    let lay = layout_with(vec![left_wall_panel(Some(1))], vec![]);
    // Among the six octave values: one number, three numbers, text, nothing, a missing value, a
    // number that is not a list, and a nested list.
    let types = r#"[{"id":1,"name":"Kept","points":[[125,0.2],[160],[250,0.5],[200,0.3,0],[500,0.8],
        ["315",0.3],[315,"0.3"],[],[400,null],0.4,null,{"hz":400},[[400,0.3]],[1000,0.9],[2000,0.85],[4000,0.8]]},
        {"id":2,"name":"Short","points":[[125,0.2],[250,0.5],[500,0.8],[1000,0.9],[2000,0.85],[4000]]},
        {"id":3,"name":"No list","points":"125,0.2"},
        {"id":4,"name":"No list","points":{"125":0.2}}]"#;
    let mut loaded: Layout = serde_json::from_str(&hand_edited(&lay, types, "1")).unwrap();
    assert_eq!(loaded.panel_types.len(), 4);
    assert_eq!(loaded.panel_types[0], PanelType::new(1, "Kept", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8]));
    assert_eq!(loaded.panel_types[1].alpha.iter().flatten().count(), 5);
    assert!(loaded.panel_types[2..].iter().all(|t| t.alpha == [None; PANEL_TYPE_POINTS]));
    loaded.clamp_into_room();
    assert_eq!(loaded.panel_types.iter().map(|t| t.id).collect::<Vec<_>>(), [1]);
    assert_eq!(loaded.objects[0].panel_type, Some(1));
}

#[test]
fn valid_panel_types_are_written_as_they_were_read() {
    let types = concat!(
        r#"[{"id":7,"name":"Octaves","points":[[125.0,0.2],[250.0,0.5],[500.0,0.8],[1000.0,0.9],[2000.0,0.85],[4000.0,0.8]]},"#,
        r#"{"id":2147483647,"name":"","points":[[50.0,0.0],[125.0,1.5],[250.0,0.5],[500.0,0.8],[1000.0,0.9],[2000.0,0.85],[4000.0,0.8],[5000.0,1.04]]}]"#
    );
    let read: Vec<PanelType> = serde_json::from_str(types).unwrap();
    assert_eq!(read[0], PanelType::new(7, "Octaves", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8]));
    assert_eq!(read[1].id, PANEL_TYPE_MAX_ID);
    assert_eq!(serde_json::to_string(&read).unwrap(), types);

    // A whole layout with types and references, text to text.
    let mut lay = layout_with(vec![left_wall_panel(Some(7)), left_wall_panel(None)], read);
    lay.panel_types.push(report_type(8));
    lay.objects.push(RoomObject { panel_type: Some(8), ..RoomObject::new(ObjectKind::Soffit, 0.3, 0.3) });
    let text = serde_json::to_string(&reloaded(&lay)).unwrap();
    assert!(text.contains(r#""panel_type":7"#) && text.contains(r#""panel_type":8"#), "{text}");
    assert_eq!(text.matches("\"panel_type\":").count(), 2, "{text}");
    assert!(text.contains(&types[..types.len() - 1]), "{text}");
    let loaded: Layout = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&loaded).unwrap(), text);
    let pretty = serde_json::to_string_pretty(&loaded).unwrap();
    let from_pretty: Layout = serde_json::from_str(&pretty).unwrap();
    assert_eq!(serde_json::to_string_pretty(&from_pretty).unwrap(), pretty);
}

#[test]
fn names_read_from_a_file_are_made_unique_and_ids_stay() {
    let named = |id: u32, name: &str| PanelType { name: name.into(), ..report_type(id) };
    let types = vec![
        named(1, "Foam"),
        named(2, "Foam"),
        named(3, " Foam "),
        named(4, "Foam 2"),
        named(5, ""),
        named(6, "Panel type 5"),
        named(7, "built-in"),
        named(8, "  Wool  "),
    ];
    let objects = (1..=8).map(|id| left_wall_panel(Some(id))).collect();
    let mut loaded = reloaded(&layout_with(objects, types));
    loaded.clamp_into_room();
    assert_eq!(loaded.panel_types.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        loaded.panel_types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["Foam", "Foam 3", "Foam 4", "Foam 2", "", "Panel type 5 2", "built-in 2", "Wool"]
    );
    // What the chooser and the lists show has no repeats, and every piece keeps its type.
    let mut labels: Vec<String> = loaded.panel_types.iter().map(PanelType::label).collect();
    labels.sort();
    labels.dedup();
    assert_eq!(labels.len(), 8);
    assert_eq!(loaded.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), (1..=8).map(Some).collect::<Vec<_>>());
    // Nothing more changes the next time, and a type can be renamed to the name it has.
    let once = loaded.clone();
    loaded.clamp_into_room();
    assert_eq!(loaded, once);
    assert!(loaded.rename_panel_type(1, "Foam") && !loaded.rename_panel_type(1, "Foam 3"));
    // A blank name is shown with the id; a new type does not take that.
    assert_eq!(loaded.panel_types[4].label(), "Panel type 5");
    assert!(!loaded.rename_panel_type(1, "Panel type 5"));
}

#[test]
fn types_are_added_copied_renamed_and_deleted() {
    let mut lay = layout_with(vec![left_wall_panel(None), left_wall_panel(None)], vec![]);
    let a = lay.add_panel_type("");
    let b = lay.add_panel_type("  Wool 10  ");
    let c = lay.add_panel_type("");
    assert_eq!((a, b, c), (1, 2, 3));
    assert_eq!(
        lay.panel_types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["Panel type", "Wool 10", "Panel type 2"]
    );
    // A new type is valid: the octave values of the built-in 10 cm panel.
    assert!(lay.panel_types.iter().all(PanelType::is_valid));
    assert_eq!(lay.panel_type(a).unwrap().octave_alpha_typed(), Some(PANEL_10_MAT.alpha));

    assert!(lay.set_panel_type_point(b, 0, Some(0.09)) && !lay.set_panel_type_point(b, 4, None));
    assert!(!lay.set_panel_type_point(99, 0, Some(0.09)));
    let copy = lay.duplicate_panel_type(b).unwrap();
    assert_eq!(copy, 4);
    assert_eq!(lay.panel_types[2].id, copy, "the copy comes after the type copied");
    assert_eq!(lay.panel_types[2].name, "Wool 10 copy");
    assert_eq!(lay.panel_types[2].alpha, lay.panel_types[1].alpha);
    assert_eq!(lay.duplicate_panel_type(99), None);

    assert!(lay.rename_panel_type(copy, " Foam 5 "));
    assert_eq!(lay.panel_type(copy).unwrap().name, "Foam 5");
    assert!(!lay.rename_panel_type(copy, "  "), "a blank name is refused");
    assert!(!lay.rename_panel_type(copy, "Wool 10"), "a name another type has is refused");
    assert!(lay.rename_panel_type(copy, "Foam 5") && !lay.rename_panel_type(99, "x"));
    assert_eq!(lay.panel_type(copy).unwrap().name, "Foam 5");
    // The chooser's own entry is not a name, and neither is what another type is shown under.
    for taken in [PANEL_TYPE_BUILT_IN, " built-in ", "Panel type", "Panel type 2"] {
        assert!(!lay.rename_panel_type(copy, taken), "{taken}");
    }
    assert_eq!(lay.panel_type(copy).unwrap().name, "Foam 5");
    assert_eq!(lay.clone().add_panel_type(PANEL_TYPE_BUILT_IN), 5);
    let mut named = lay.clone();
    let id = named.add_panel_type(PANEL_TYPE_BUILT_IN);
    assert_eq!(named.panel_type(id).unwrap().name, "Built-in 2");

    // Assigning: only to treatment pieces, only types that exist.
    lay.objects.push(RoomObject::new(ObjectKind::Sofa, 2.0, 4.0));
    assert!(lay.set_object_panel_type(0, Some(b)) && lay.set_object_panel_type(1, Some(b)));
    assert!(!lay.set_object_panel_type(1, Some(99)) && !lay.set_object_panel_type(2, Some(b)));
    assert!(!lay.set_object_panel_type(7, None));
    assert_eq!(lay.panel_type_users(b), 2);
    assert!(lay.set_object_panel_type(1, Some(copy)));

    // Deleting a type puts the objects that used it back on their built-in values, and leaves
    // the others alone.
    let before = lay.clone();
    assert!(lay.delete_panel_type(b));
    assert!(lay.panel_type(b).is_none());
    assert_eq!(lay.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [None, Some(copy), None]);
    assert!(!lay.delete_panel_type(b));
    // The layout as it was (one undo step) has both the type and the assignments.
    assert_eq!(before.panel_type_users(b), 1);
    assert_eq!(before.panel_type_of(&before.objects[0]).map(|t| t.id), Some(b));
    // Typing a size leaves the type as it is.
    let types = lay.panel_types.clone();
    lay.objects[1].w = 0.25;
    lay.objects[1].h = 2.0;
    lay.clamp_into_room();
    assert_eq!(lay.panel_types, types);
    assert_eq!(lay.objects[1].panel_type, Some(copy));
}

#[test]
fn a_typed_panel_absorbs_as_its_type_says_in_the_octave_bands() {
    let types = [report_type(1)];
    let (plain, typed) = (left_wall_panel(None), left_wall_panel(Some(1)));
    let used = types[0].octave_alpha().unwrap();

    // Its material: the type's values, the name and scattering of its kind.
    let mat = material_of(&typed, &types).unwrap();
    assert_eq!((mat.name, mat.scattering, mat.alpha), (PANEL_10_MAT.name, PANEL_10_MAT.scattering, used));
    assert_eq!(material_of(&plain, &types), Some(PANEL_10_MAT));
    assert_eq!(material_of(&typed, &[]), Some(PANEL_10_MAT));
    assert_eq!(material_of(&RoomObject::new(ObjectKind::Sofa, 2.0, 4.0), &types), None);
    // A soffit keeps its own scattering.
    let soffit = RoomObject { panel_type: Some(1), ..RoomObject::new(ObjectKind::Soffit, 0.21, 0.21) };
    let s_mat = material_of(&soffit, &types).unwrap();
    assert_eq!((s_mat.scattering, s_mat.alpha), (crate::treatment::SOFFIT_MAT.scattering, used));

    // What it adds to the room: 0.72 m² of face, two 0.12 m² sides, top and bottom 0.06 m² each
    // at the type's values, less the 0.72 m² of wall it covers.
    let (lo, hi) = treatment_box(room(), &typed);
    let (exposed, covered) = exposed_and_covered_areas(room(), lo, hi);
    assert!((exposed - 1.08).abs() < 1e-9 && (covered - 0.72).abs() < 1e-9, "{exposed} {covered}");
    let got = object_absorption_on(room(), &typed, &types, FloorCovering::Hard).unwrap();
    for b in 0..NB {
        let want = 1.08 * used[b] - 0.72 * WALLS.alpha[b];
        assert!((got[b] - want).abs() < 1e-9, "band {b}: {} vs {want}", got[b]);
    }
    assert!((got[0] - (1.08 * 2.05 / 3.0 - 0.72 * 0.12)).abs() < 1e-9);
    // Without the type, exactly what it was.
    assert_eq!(object_absorption_on(room(), &plain, &types, FloorCovering::Hard), object_absorption_in(room(), &plain));
    assert_eq!(object_absorption_on(room(), &typed, &[], FloorCovering::Hard), object_absorption_in(room(), &plain));
    assert_eq!(object_absorption_in(room(), &typed), object_absorption_in(room(), &plain));
}

#[test]
fn the_absorption_list_has_one_row_per_panel_type() {
    let mut second = left_wall_panel(Some(1));
    second.y = 3.5;
    let mut third = left_wall_panel(None);
    third.y = 0.8;
    let lay = layout_with(vec![left_wall_panel(Some(1)), second, third], vec![report_type(1)]);
    let (rows, _) = Scene::new(&lay).absorption();
    let row = |name: &str| rows.iter().find(|(n, _)| n == name).map(|(_, a)| *a);
    let used = report_type(1).octave_alpha().unwrap();
    // Two panels of the type in one row under its name; the third in its kind's row.
    let typed = row("Report").expect("a row for the type");
    let built_in = row(PANEL_10_MAT.name).expect("a row for the built-in panel");
    for b in 0..NB {
        assert!((typed[b] - 2.0 * 1.08 * used[b]).abs() < 1e-9, "band {b}: {}", typed[b]);
        assert!((built_in[b] - 1.08 * PANEL_10_MAT.alpha[b]).abs() < 1e-9, "band {b}: {}", built_in[b]);
    }
    assert_eq!(rows.iter().filter(|(n, _)| n == "Report").count(), 1);

    // The same room with the type not assigned: no such row, and a different reverberation time.
    let mut plain = lay.clone();
    plain.objects.iter_mut().for_each(|o| o.panel_type = None);
    let (plain_rows, _) = Scene::new(&plain).absorption();
    assert!(plain_rows.iter().all(|(n, _)| n != "Report"));
    let (e_typed, e_plain) = (Scene::new(&lay).eyring(), Scene::new(&plain).eyring());
    assert!(e_typed[0] < e_plain[0], "more absorption at 125 Hz: {} vs {}", e_typed[0], e_plain[0]);

    // A type named like a row that is already there keeps a row of its own.
    let mut clash = lay.clone();
    clash.panel_types[0].name = "Walls".into();
    let (clash_rows, _) = Scene::new(&clash).absorption();
    let walls = |r: &[(String, Bands)]| r.iter().find(|(n, _)| n == "Walls").map(|(_, a)| *a);
    assert_eq!(walls(&clash_rows), walls(&rows));
    assert_eq!(clash_rows.iter().find(|(n, _)| n == "Walls (panel type)").map(|(_, a)| *a), Some(typed));
    assert_eq!(Scene::new(&clash).eyring(), e_typed);
}

#[test]
fn a_typed_panel_changes_the_ray_trace_and_the_reflection_off_it() {
    let opts = SimOptions { rays: 1500, seed: 3 };
    let run = |lay: &Layout| simulate(lay, &opts, &AtomicBool::new(false)).unwrap();
    // A panel at each side-wall first reflection.
    let mut plain = layout_with(vec![], vec![]);
    for _ in 0..2 {
        let p = plain.new_object(ObjectKind::Panel5);
        plain.objects.push(p);
    }
    // A type that reflects nearly everything.
    let mut typed = plain.clone();
    typed.panel_types = vec![PanelType::new(4, "Hard board", [0.02; NB])];
    typed.objects.iter_mut().for_each(|o| o.panel_type = Some(4));
    let (a_plain, a_typed) = (run(&plain), run(&typed));
    assert!(a_typed.rt60[3] > a_plain.rt60[3], "1 kHz: {} vs {}", a_typed.rt60[3], a_plain.rt60[3]);
    assert!(a_typed.absorption.iter().any(|(n, _)| n == "Hard board"));

    // The bounce off the panel: louder by the difference in what is reflected, and described by
    // the type's name.
    let off_panel = |a: &crate::acoustics::Acoustics| {
        a.speakers
            .iter()
            .flat_map(|s| &s.reflections)
            .find(|r| matches!(r.surface, Surface::Object { index: 0, top: false }))
            .cloned()
            .expect("a reflection off the first panel")
    };
    let (r_plain, r_typed) = (off_panel(&a_plain), off_panel(&a_typed));
    let mat = crate::treatment::PANEL_5_MAT;
    for b in 0..NB {
        let want = 10.0 * ((1.0 - 0.02) / (1.0 - mat.alpha[b])).log10();
        let got = r_typed.level_db[b] - r_plain.level_db[b];
        assert!((got - want).abs() < 1e-6, "band {b}: {got} vs {want}");
    }
    assert_eq!(r_typed.material, mat.name);
    // A panel mounted on a wall is named with its wall, as it is shown with the walls.
    let wall = crate::acoustics::surface_wall(&typed, r_typed.surface).expect("mounted on a wall").name();
    assert_eq!(describe_surface(&typed, &r_typed), format!("Hard board on the {wall}"));
    assert_eq!(
        describe_surface(&plain, &r_plain),
        format!("{} on the {wall}", ObjectKind::Panel5.name().to_lowercase())
    );
    // Standing free in the room it is met on its side.
    let mut free = plain.clone();
    free.objects[0].x = 2.0;
    assert_eq!(crate::acoustics::surface_wall(&free, r_plain.surface), None);
    assert_eq!(describe_surface(&free, &r_plain), format!("side of the {}", ObjectKind::Panel5.name().to_lowercase()));

    // The plan follows the type: the bounces the built-in panels treat are still covered with
    // the hard board there, and no longer treated.
    let marks = |lay: &Layout| analyze(lay).reflections.iter().map(|r| (r.covered, r.treated)).collect::<Vec<_>>();
    let (with_plain, with_typed) = (marks(&plain), marks(&typed));
    assert!(with_plain.iter().filter(|&&m| m == (true, true)).count() == 2, "{with_plain:?}");
    assert!(with_plain.iter().all(|&(covered, treated)| covered == treated), "{with_plain:?}");
    assert_eq!(with_typed, with_plain.iter().map(|&(covered, _)| (covered, false)).collect::<Vec<_>>());
}

#[test]
fn a_typed_panel_damps_the_modes_as_its_bass_curve_says() {
    let types = [report_type(1)];
    let (plain, typed) = (left_wall_panel(None), left_wall_panel(Some(1)));
    let model = |objects: &[RoomObject], types: &[PanelType]| {
        let mut m = ModalModel::new(room(), 300.0, 0.7, crate::SPEED_OF_SOUND);
        apply_modal_damping_typed(&mut m, objects, types);
        m
    };
    let (bare, built_in, with_type) = (model(&[], &[]), model(&[plain], &types), model(&[typed], &types));
    // Each mode's added damping is in proportion to the absorption at the mode's frequency:
    // the type's bass curve in place of the built-in curve, the geometry being the same.
    let mut checked = 0;
    for ((m0, m1), m2) in bare.modes.iter().zip(&built_in.modes).zip(&with_type.modes) {
        let f = m0.omega / (2.0 * PI);
        let (add_built_in, add_typed) = (m1.delta - m0.delta, m2.delta - m0.delta);
        if add_built_in < 1e-9 {
            continue;
        }
        let want = add_built_in * types[0].bass_alpha(f) / lf_alpha(&plain, f);
        assert!((add_typed - want).abs() < 1e-9 * want.max(1.0), "{f:.1} Hz: {add_typed} vs {want}");
        checked += 1;
    }
    assert!(checked > 20, "{checked}");
    // The type is weaker than the built-in 10 cm panel at 40 Hz and stronger at 200 Hz.
    assert!(lf_alpha_typed(&typed, &types, 40.0) < lf_alpha(&plain, 40.0));
    assert!(lf_alpha_typed(&typed, &types, 200.0) > lf_alpha(&plain, 200.0));
    assert!((lf_alpha_typed(&typed, &types, 40.0) - 0.0576).abs() < 1e-12);

    // Thickness and size do not scale a type's curve, as they do the built-in one.
    let thick = RoomObject { w: 0.25, d: 1.2, ..typed };
    for f in [40.0, 63.0, 100.0, 200.0, 400.0] {
        assert_eq!(lf_alpha_typed(&thick, &types, f), lf_alpha_typed(&typed, &types, f));
        assert_eq!(lf_alpha_typed(&thick, &types, f), types[0].bass_alpha(f));
        assert!(lf_alpha(&thick, f) > lf_alpha(&plain, f));
        // No type, a missing type, a type that is not valid: the built-in curve.
        assert_eq!(lf_alpha_typed(&plain, &types, f), lf_alpha(&plain, f));
        assert_eq!(lf_alpha_typed(&typed, &[], f), lf_alpha(&plain, f));
        let mut broken = report_type(1);
        broken.alpha[10] = None;
        assert_eq!(lf_alpha_typed(&typed, &[broken], f), lf_alpha(&plain, f));
    }

    // The planner's mode list follows: corner soffits of a type that absorbs almost nothing in
    // the bass leave the lowest mode ringing longer than built-in soffits do.
    let mut soffits = layout_with(vec![], vec![PanelType::new(2, "Thin", [0.05, 0.3, 0.8, 0.9, 0.9, 0.9])]);
    for _ in 0..4 {
        let s = soffits.new_object(ObjectKind::Soffit);
        soffits.objects.push(s);
    }
    let t_built_in = analyze(&soffits).modes[0].t60_s;
    soffits.objects.iter_mut().for_each(|o| o.panel_type = Some(2));
    let t_typed = analyze(&soffits).modes[0].t60_s;
    assert!(t_typed > t_built_in + 0.05, "{t_typed} vs {t_built_in}");
}

#[test]
fn an_object_without_a_type_gives_exactly_the_results_it_gave() {
    let mut plain = layout_with(vec![left_wall_panel(None)], vec![]);
    for kind in [ObjectKind::Soffit, ObjectKind::Panel15, ObjectKind::Sofa] {
        let o = plain.new_object(kind);
        plain.objects.push(o);
    }
    // Types that nothing uses, and objects pointing at a type that is not there.
    let mut unused = plain.clone();
    unused.panel_types = vec![report_type(1), PanelType::new(2, "Octaves", [0.2, 0.5, 0.8, 0.9, 0.85, 0.8])];
    let mut dangling = unused.clone();
    dangling.objects.iter_mut().for_each(|o| o.panel_type = Some(9));

    // Modal damping: the same as through the call that knows no types.
    let damped = |objects: &[RoomObject], types: Option<&[PanelType]>| {
        let mut m = ModalModel::new(room(), 300.0, 0.7, crate::SPEED_OF_SOUND);
        match types {
            Some(t) => apply_modal_damping_typed(&mut m, objects, t),
            None => apply_modal_damping(&mut m, objects),
        }
        m.modes.iter().map(|m| m.delta.to_bits()).collect::<Vec<_>>()
    };
    let reference = damped(&plain.objects, None);
    assert_eq!(damped(&plain.objects, Some(&unused.panel_types)), reference);
    assert_eq!(damped(&dangling.objects, Some(&dangling.panel_types)), reference);

    let opts = SimOptions { rays: 1200, seed: 5 };
    let (a, s) = (analyze(&plain), simulate(&plain, &opts, &AtomicBool::new(false)).unwrap());
    for other in [&unused, &dangling] {
        let b = analyze(other);
        assert_eq!((&b.curve, &b.modes, &b.reflections), (&a.curve, &a.modes, &a.reflections));
        assert_eq!(b.scores.rough_db.to_bits(), a.scores.rough_db.to_bits());
        assert_eq!(simulate(other, &opts, &AtomicBool::new(false)).unwrap(), s);
        assert_eq!(Scene::new(other).absorption(), Scene::new(&plain).absorption());
    }
}

#[test]
fn ids_stay_in_range() {
    // A type whose id is out of range is dropped on load, and its objects go back to built-in.
    let big = PANEL_TYPE_MAX_ID + 1;
    let mut lay = layout_with(
        vec![left_wall_panel(Some(u32::MAX)), left_wall_panel(Some(big)), left_wall_panel(Some(PANEL_TYPE_MAX_ID))],
        vec![report_type(u32::MAX), report_type(big), report_type(PANEL_TYPE_MAX_ID)],
    );
    lay.sanitize_panel_types();
    assert_eq!(lay.panel_types.iter().map(|t| t.id).collect::<Vec<_>>(), [PANEL_TYPE_MAX_ID]);
    assert_eq!(lay.objects.iter().map(|o| o.panel_type).collect::<Vec<_>>(), [None, None, Some(PANEL_TYPE_MAX_ID)]);

    // With the highest id taken, a new type gets the lowest free one.
    assert_eq!(lay.add_panel_type(""), 1);
    assert_eq!(lay.duplicate_panel_type(PANEL_TYPE_MAX_ID), Some(2));
    assert!(lay.panel_types.iter().all(PanelType::is_valid));
    // Even before the types are made safe, adding one does not overflow.
    let mut raw = layout_with(vec![], vec![report_type(u32::MAX)]);
    assert_eq!(raw.add_panel_type(""), 1);
}

#[test]
fn one_bad_entry_in_panel_types_does_not_wipe_valid_entries() {
    let raw = r#"{
        "panel_types": [
            {"id": 1, "name": "Good one", "points": [[125,0.2],[250,0.4],[500,0.7],[1000,0.9],[2000,0.95],[4000,0.9]]},
            {"id": 1, "id": 2, "name": "Duplicate key", "points": []},
            "not-an-object",
            {"id": 3, "name": "Good two", "points": [[125,0.3],[250,0.5],[500,0.8],[1000,0.9],[2000,0.9],[4000,0.85]]}
        ]
    }"#;
    let lay: Layout = serde_json::from_str(raw).unwrap();
    let names: Vec<&str> = lay.panel_types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Good one", "Good two"]);
}

/// A diffuser: the absorption of a hard panel, and scattering that rises with the frequency.
fn diffuser(id: u32) -> PanelType {
    let scattering = [0.15, 0.20, 0.40, 0.75, 0.80, 0.70].map(Some);
    PanelType { scattering, ..PanelType::new(id, "Diffuser", [0.20, 0.25, 0.35, 0.25, 0.20, 0.20]) }
}

#[test]
fn a_type_scatters_as_typed_and_as_its_kind_where_left_blank() {
    let mut t = diffuser(1);
    t.scattering[1] = None;
    t.scattering[5] = Some(1.2);
    let typed = left_wall_panel(Some(1));
    let mat = material_of(&typed, std::slice::from_ref(&t)).unwrap();
    assert_eq!(mat.scattering, [0.15, PANEL_10_MAT.scattering[1], 0.40, 0.75, 0.80, PANEL_TYPE_ALPHA_LIMIT]);
    assert_eq!(mat.alpha, t.octave_alpha().unwrap());
    // The first reflection off it is weaker by what each band scatters.
    let level = |types: Vec<PanelType>| {
        let lay = layout_with(vec![RoomObject { y: 0.0, d: 5.0, h: 2.2, ..typed }], types);
        let a = simulate(&lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
        let hit = |r: &&crate::acoustics::EarlyReflection| matches!(r.surface, Surface::Object { index: 0, .. });
        a.speakers[0].reflections.iter().find(hit).expect("a reflection off the panel").level_db
    };
    let (with, without) = (level(vec![t.clone()]), level(vec![PanelType { scattering: [None; NB], ..t }]));
    for b in 0..NB {
        let want = 10.0 * ((1.0 - mat.scattering[b]) / (1.0 - PANEL_10_MAT.scattering[b])).log10();
        assert!((with[b] - without[b] - want).abs() < 1e-9, "band {b}: {} {} {want}", with[b], without[b]);
    }
}

#[test]
fn scattering_values_are_checked_as_absorption_values_are() {
    let mut lay = layout_with(vec![], vec![PanelType::new(1, "A", [0.2; NB])]);
    assert!(lay.set_panel_type_scattering(1, 0, Some(0.0)) && lay.set_panel_type_scattering(1, 5, Some(1.5)));
    for bad in [-0.1, 1.51, f64::NAN, f64::INFINITY] {
        assert!(!lay.set_panel_type_scattering(1, 0, Some(bad)), "{bad}");
    }
    assert!(!lay.set_panel_type_scattering(1, NB, Some(0.5)) && !lay.set_panel_type_scattering(2, 0, Some(0.5)));
    assert_eq!(lay.panel_types[0].scattering, [Some(0.0), None, None, None, None, Some(1.5)]);
    assert!(lay.set_panel_type_scattering(1, 0, None) && lay.panel_types[0].is_valid());
    lay.panel_types[0].scattering[2] = Some(f64::NAN);
    assert!(!lay.panel_types[0].is_valid());
}

#[test]
fn scattering_is_saved_only_when_there_is_some() {
    let mut lay = layout_with(vec![left_wall_panel(Some(1))], vec![diffuser(1), PanelType::new(2, "Plain", [0.2; NB])]);
    lay.panel_types[0].scattering[1] = None;
    let lay = reloaded(&lay);
    let json = serde_json::to_string(&lay).unwrap();
    assert!(
        json.contains(r#""scattering":[[125.0,0.15],[500.0,0.4],[1000.0,0.75],[2000.0,0.8],[4000.0,0.7]]"#),
        "{json}"
    );
    assert_eq!(json.matches("scattering").count(), 1, "{json}");
    let loaded: Layout = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.panel_types, lay.panel_types);
    assert_eq!(serde_json::to_string(&loaded).unwrap(), json);

    // Values that are not two numbers, not at an octave band or out of range do not fail the file.
    let octaves = "[[125,0.2],[250,0.5],[500,0.8],[1000,0.9],[2000,0.85],[4000,0.8]]";
    let odd = |scattering: &str| {
        let types = format!(r#"[{{"id":1,"name":"A","points":{octaves},"scattering":{scattering}}}]"#);
        let mut lay: Layout = serde_json::from_str(&hand_edited(&lay, &types, "1")).unwrap();
        lay.clamp_into_room();
        lay.panel_types[0].scattering
    };
    for nothing in ["null", "0.5", "\"0.5\"", "{}", "[]", "[0.5, null, [500], [315, 0.5]]"] {
        assert_eq!(odd(nothing), [None; NB], "{nothing}");
    }
    assert_eq!(odd("[[500, 0.4], [1000, 7], [2000, -1]]"), [None, None, Some(0.4), Some(1.5), Some(0.0), None]);
}

#[test]
fn scattering_can_be_estimated_from_the_width_of_the_pattern() {
    // Halfway from 0.10 to 0.55 where the pattern is half a wavelength wide, rising throughout.
    let half_wave = crate::SPEED_OF_SOUND / 1000.0 / 2.0;
    let s = PanelType::scattering_of_pattern(half_wave).unwrap();
    assert!((s[3] - 0.325).abs() <= 0.0051, "{s:?}");
    assert!(s.windows(2).all(|w| w[1] > w[0]) && s[0] < 0.12 && s[5] > 0.50 && s[5] < 0.55, "{s:?}");
    // The example for 15 cm in Fig. 9 of the paper, read by eye at 500 Hz to 4 kHz.
    let drawn = [0.115, 0.30, 0.48, 0.50];
    let ours = PanelType::scattering_of_pattern(0.15).unwrap();
    assert!(ours[2..].iter().zip(drawn).all(|(a, b)| (a - b).abs() < 0.045), "{ours:?}");
    // A pattern twice as wide does the same an octave lower.
    let wide = PanelType::scattering_of_pattern(2.0 * half_wave).unwrap();
    assert_eq!(wide[..5], s[1..]);

    let mut lay = layout_with(vec![], vec![diffuser(1)]);
    for bad in [0.0, -0.1, 0.009, 2.1, f64::NAN, f64::INFINITY] {
        assert!(!lay.estimate_panel_type_scattering(1, bad), "{bad}");
    }
    assert!(!lay.estimate_panel_type_scattering(2, half_wave));
    assert_eq!(lay.panel_types[0], diffuser(1));
    assert!(lay.estimate_panel_type_scattering(1, half_wave));
    assert_eq!(lay.panel_types[0].scattering, s.map(Some));
}

#[test]
fn a_seat_close_to_a_diffuser_gets_a_note() {
    let note = |y: f64, t: PanelType, disabled: bool| {
        // A panel in the middle of the back wall, and the seat in front of it.
        let panel = RoomObject {
            panel_type: Some(1),
            disabled,
            ..RoomObject::sized(ObjectKind::Panel10, 1.8, room().length - 0.1, 1.2, 0.1)
        };
        let mut lay = layout_with(vec![panel], vec![t]);
        lay.seat.y = y;
        let a = simulate(&lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
        a.tips.into_iter().find(|t| t.text.contains("diffuser ("))
    };
    let room_length = room().length;
    let near = note(room_length - 1.3, diffuser(1), false).expect("a note");
    assert!(near.text.starts_with("The seat is 120 cm from the diffuser (Diffuser). About 300 cm"), "{}", near.text);
    assert_eq!(near.kind, crate::planner::TipKind::Info);
    assert!(note(room_length - 1.3, diffuser(1), true).is_none(), "disabled");
    assert!(note(room_length - 1.3, PanelType::new(1, "Plain", [0.2; NB]), false).is_none(), "not a diffuser");
    assert!(note(room_length - 3.2, diffuser(1), false).is_none(), "far enough");
    // One that works from 1 kHz up: 1.5 m is enough.
    let high = || PanelType { scattering: [0.0, 0.0, 0.1, 0.6, 0.8, 0.7].map(Some), ..diffuser(1) };
    let near = note(room_length - 1.3, high(), false).expect("a note");
    assert!(near.text.contains("About 150 cm") && near.detail.contains("here 1000 Hz"), "{near:?}");
    assert!(note(room_length - 1.8, high(), false).is_none() && note(room_length - 1.8, diffuser(1), false).is_some());
    let from = |s: [f64; NB]| PanelType { scattering: s.map(Some), ..diffuser(1) }.diffuser_from_hz();
    assert_eq!(from([0.1, 0.4, 0.5, 0.6, 0.7, 0.7]), Some(250.0));
    assert_eq!(from([0.1, 0.1, 0.1, 0.2, 0.8, 0.6]), Some(2000.0));
    assert_eq!(from([0.1, 0.1, 0.4, 0.2, 0.2, 0.2]), None, "no diffuser");
    // Never more than 3 m, also for one that works from 250 Hz up.
    let low = PanelType { scattering: [0.1, 0.4, 0.5, 0.6, 0.7, 0.7].map(Some), ..diffuser(1) };
    assert!(note(room_length - 3.2, low, false).is_none());

    // Of two, the one closer for its distance: 1.5 of 3 m rather than 1.2 of 1.5 m.
    let piece = |id: u32, y: f64| RoomObject {
        panel_type: Some(id),
        ..RoomObject::sized(ObjectKind::Panel10, 1.8, y, 1.2, 0.1)
    };
    let types = vec![diffuser(1), PanelType { name: "High".into(), id: 2, ..high() }];
    let mut lay = layout_with(vec![piece(1, room_length - 0.1), piece(2, room_length - 2.9)], types);
    lay.seat.y = room_length - 1.6;
    let a = simulate(&lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
    let tip = a.tips.iter().find(|t| t.text.contains("diffuser (")).unwrap();
    assert!(tip.text.starts_with("The seat is 150 cm from the diffuser (Diffuser)"), "{}", tip.text);
    assert!(diffuser(1).is_diffuser() && !report_type(1).is_diffuser());
}

#[test]
fn the_basic_diffuser_is_added_once_and_can_be_edited() {
    let mut lay = layout_with(Vec::new(), Vec::new());
    let id = lay.add_basic_diffuser();
    let t = lay.panel_type(id).unwrap().clone();
    assert!(t.is_valid() && t.is_diffuser() && t.label() == BASIC_DIFFUSER);
    assert_eq!((lay.add_basic_diffuser(), lay.basic_diffuser()), (id, Some(id)));
    // Saved and read like any type.
    let back = reloaded(&lay);
    assert_eq!((back.panel_types.last(), back.basic_diffuser()), (Some(&t), Some(id)));
    // With other values it is the user's own type, and the next one gets a number.
    assert!(lay.set_panel_type_scattering(id, 3, Some(0.5)) && lay.basic_diffuser().is_none());
    let next = lay.add_basic_diffuser();
    assert_eq!(lay.panel_type(next).unwrap().label(), "Basic diffuser 2");
    assert_eq!(lay.basic_diffuser(), Some(next));
}

/// The note on the distance to a diffuser, if the layout gets one.
fn diffuser_note(lay: &Layout) -> Option<String> {
    let a = simulate(lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
    a.tips.into_iter().find(|t| t.text.contains("diffuser (")).map(|t| t.text)
}

#[test]
fn a_ceiling_diffuser_gets_no_note_and_hides_no_other() {
    let above = |lay: &Layout| RoomObject {
        panel_type: Some(1),
        ..RoomObject::ceiling_panel(ObjectKind::Panel10, lay.seat.x, lay.seat.y, true)
    };
    let mut lay = layout_with(vec![], vec![diffuser(1), PanelType { name: "Wall one".into(), ..diffuser(2) }]);
    lay.objects = vec![above(&lay)];
    assert_eq!(diffuser_note(&lay), None);
    // One on the wall behind the seat, farther away than the one above it.
    lay.seat.y = room().length - 2.2;
    let wall = RoomObject::sized(ObjectKind::Panel10, 1.8, room().length - 0.1, 1.2, 0.1);
    lay.objects = vec![above(&lay), RoomObject { panel_type: Some(2), ..wall }];
    let text = diffuser_note(&lay).expect("a note");
    assert!(text.starts_with("The seat is 210 cm from the diffuser (Wall one)"), "{text}");
    // The air gap behind a panel brings its front closer.
    lay.objects[1].air_gap = Some(0.10);
    assert!(diffuser_note(&lay).unwrap().starts_with("The seat is 200 cm"));
}

#[test]
fn a_diffuser_behind_a_wall_gets_no_note() {
    use crate::room::{Bay, CutoutCorner, Footprint, RidgeAxis, SlopeWall};
    let wall = |x: f64, w: f64, h: f64| RoomObject {
        h,
        ..RoomObject::sized(ObjectKind::Wall, x, room().length - 0.8, w, 0.1)
    };
    let behind_from = |x: f64, walls: Vec<RoomObject>| {
        let panel = RoomObject::sized(ObjectKind::Panel10, 1.65, room().length - 0.1, 1.2, 0.1);
        let mut objects = vec![RoomObject { panel_type: Some(1), ..panel }];
        objects.extend(walls);
        let mut lay = layout_with(objects, vec![diffuser(1)]);
        (lay.seat.x, lay.seat.y) = (x, room().length - 1.6);
        diffuser_note(&lay)
    };
    let behind = |walls: Vec<RoomObject>| behind_from(2.25, walls);
    assert!(behind(vec![]).is_some());
    assert_eq!(behind(vec![wall(0.0, 4.5, 0.0)]), None);
    // One that is switched off, or that the seat looks over, hides nothing.
    assert!(behind(vec![RoomObject { disabled: true, ..wall(0.0, 4.5, 0.0) }]).is_some());
    assert!(behind(vec![wall(0.0, 4.5, 0.6)]).is_some());
    // One that hides only the near end of it: the distance is the one to the part in view.
    let (whole, part) = (behind_from(1.0, vec![]).unwrap(), behind_from(1.0, vec![wall(1.2, 0.3, 0.0)]).unwrap());
    assert!(whole.starts_with("The seat is 163 cm") && part.starts_with("The seat is 178 cm"), "{whole} {part}");
    // Two that meet in the middle leave no gap; a doorway between two shows a part of it.
    assert_eq!(behind(vec![wall(0.0, 2.25, 0.0), wall(2.25, 2.25, 0.0)]), None);
    assert!(behind(vec![wall(0.0, 1.9, 0.0), wall(2.1, 2.4, 0.0)]).is_some());
    // A narrow one right in front of it leaves both ends in view.
    let ends = behind(vec![wall(2.1, 0.3, 0.0)]).unwrap();
    assert!(ends.starts_with("The seat is 153 cm"), "{ends}");

    // In the back wing of an L-shaped room, on the side of the wall that faces the wing.
    let in_wing = |x: f64| {
        let panel = RoomObject::sized(ObjectKind::Panel10, 2.4, 4.0, 0.1, 1.2);
        let mut lay = layout_with(vec![RoomObject { panel_type: Some(1), ..panel }], vec![diffuser(1)]);
        let corner = CutoutCorner::BackRight;
        lay.room = room().with_footprint(Footprint::LShape { corner, cut_width: 2.0, cut_length: 2.5 });
        (lay.seat.x, lay.seat.y) = (x, 3.0);
        diffuser_note(&lay)
    };
    assert!(in_wing(1.5).is_some());
    assert_eq!(in_wing(4.0), None);

    // High on the wall above the opening of a bay with a lower ceiling, on the side of the room:
    // the wall hides it from a seat in the bay, unless it hangs low enough to be seen under it.
    let gable = RoomDims::gable(4.5, 6.6, 2.4, 3.6, RidgeAxis::FrontToBack).with_bay(Some(Bay::new(SlopeWall::Back)));
    let (opening, _) = gable.bay_headers()[0];
    let above_opening = |bottom: f64, seat_from_wall: f64| {
        let panel = RoomObject::sized(ObjectKind::Panel5, 2.05, opening.y0 - 0.05, 0.4, 0.05);
        let panel = RoomObject { panel_type: Some(1), h: 0.2, bottom: Some(bottom), ..panel };
        let mut lay = layout_with(vec![panel], vec![diffuser(1)]);
        lay.room = gable;
        (lay.seat.x, lay.seat.y) = (2.25, opening.y0 + seat_from_wall);
        diffuser_note(&lay)
    };
    assert!(above_opening(3.25, -1.0).is_some());
    assert_eq!(above_opening(3.25, 0.5), None);
    assert!(above_opening(2.97, 0.5).is_some());
}

#[test]
fn a_mean_scattering_of_exactly_the_limit_makes_a_diffuser() {
    let is = |s: [f64; 4]| {
        let scattering = [0.0, 0.0, s[0], s[1], s[2], s[3]].map(Some);
        PanelType { scattering, ..diffuser(1) }.is_diffuser()
    };
    // Their sum comes out just below 1.2.
    assert!([0.10, 0.24, 0.29, 0.57].iter().sum::<f64>() < 1.2);
    assert!(is([0.10, 0.24, 0.29, 0.57]) && is([0.30; 4]));
    assert!(!is([0.10, 0.24, 0.29, 0.56]));
    // One that works only from 4 kHz up.
    let high = PanelType { scattering: [0.1, 0.1, 0.25, 0.25, 0.25, 0.5].map(Some), ..diffuser(1) };
    assert_eq!(high.diffuser_from_hz(), Some(4000.0));
}

#[test]
fn a_copy_of_the_basic_diffuser_is_a_type_of_its_own() {
    let mut lay = layout_with(Vec::new(), Vec::new());
    let id = lay.add_basic_diffuser();
    let copy = lay.duplicate_panel_type(id).unwrap();
    assert_eq!(lay.panel_type(copy).unwrap().scattering, lay.panel_type(id).unwrap().scattering);
    assert!(lay.set_panel_type_scattering(id, 3, Some(0.5)));
    assert_eq!(lay.basic_diffuser(), None);
    let next = lay.add_basic_diffuser();
    assert!(next != id && next != copy);
    assert_eq!(
        (lay.panel_type(next).unwrap().label().as_str(), lay.basic_diffuser()),
        ("Basic diffuser 2", Some(next))
    );
}

#[test]
fn diffuser_distance_uses_panel_box_and_notes_the_3m_cap_below_500hz() {
    let room_len = room().length;
    // Panel at x = 1.8..3.0, depth 0.1, flush on back wall with a 0.3 m air gap: panel is y = 5.6..5.7,
    // while `solid` includes the empty gap y = 5.7..6.0.
    let panel = RoomObject {
        panel_type: Some(1),
        air_gap: Some(0.30),
        ..RoomObject::sized(ObjectKind::Panel10, 1.8, room_len - 0.1, 1.2, 0.1)
    };
    let low = PanelType { scattering: [0.35, 0.40, 0.50, 0.60, 0.70, 0.70].map(Some), ..diffuser(1) };
    let mut lay = layout_with(vec![panel], vec![low]);
    // Seat beside the panel near the back wall: 10 cm from the empty gap in y, 20 cm past x = 3.0,
    // so the panel corner (3.0, 5.7) is hypot(0.2, 0.2) ≈ 28 cm away (not 20 cm to the gap).
    (lay.seat.x, lay.seat.y) = (3.2, room_len - 0.1);
    let a = simulate(&lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
    let tip = a.tips.iter().find(|t| t.text.contains("diffuser (")).expect("a note");
    assert!(tip.text.starts_with("The seat is 28 cm from the diffuser"), "{}", tip.text);
    assert!(tip.detail.contains("here 125 Hz, capped at 300 cm"), "{}", tip.detail);
}

#[test]
fn add_basic_diffuser_name_is_reserved_and_basic_diffuser_rejects_odd_suffixes() {
    let mut lay = layout_with(Vec::new(), Vec::new());
    let id = lay.add_panel_type(PANEL_TYPE_ADD_BASIC);
    assert_eq!(lay.panel_type(id).unwrap().label(), format!("{PANEL_TYPE_ADD_BASIC} 2"));
    assert!(!lay.rename_panel_type(id, PANEL_TYPE_ADD_BASIC));
    assert!(!lay.rename_panel_type(id, "+ basic diffuser"));
    lay.panel_types[0].name = "+ Basic diffuser".into();
    lay.sanitize_panel_types();
    assert_ne!(lay.panel_types[0].label(), PANEL_TYPE_ADD_BASIC);

    // Only the unmodified base name or a canonical number >= 2 counts as the ready-made diffuser.
    let mut lay = layout_with(Vec::new(), Vec::new());
    let basic = lay.add_basic_diffuser();
    for odd in ["Basic diffuser +2", "Basic diffuser 02", "Basic diffuser 0", "Basic diffuser 1"] {
        lay.panel_types[0].name = odd.into();
        assert_eq!(lay.basic_diffuser(), None, "{odd}");
    }
    lay.panel_types[0].name = "Basic diffuser 2".into();
    assert_eq!(lay.basic_diffuser(), Some(basic));
}

#[test]
fn is_diffuser_and_diffuser_from_hz_share_tolerance() {
    let near = PanelType {
        scattering: [0.0, 0.0, 0.299_999_999_9, 0.299_999_999_9, 0.299_999_999_9, 0.299_999_999_9].map(Some),
        ..diffuser(1)
    };
    assert!(near.is_diffuser());
    assert_eq!(near.diffuser_from_hz(), Some(500.0));
}
