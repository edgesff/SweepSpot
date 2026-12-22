//! Tests for Auto-place choices/animations, panel pinning, and wall-panel height/air-gap editing.

use super::*;

#[test]
fn acoustic_panels_can_be_pinned_and_other_objects_cannot() {
    let mut lay = sample_layout();
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6),
        RoomObject::new(ObjectKind::Sofa, 2.0, 3.0),
        RoomObject::new(ObjectKind::Soffit, 0.21, 0.21),
    ];
    let mut c = test_controller(lay);
    let item = |c: &Controller, k: usize| object_item(&c.layout, k);
    let (panel, sofa, trap) = (item(&c, 0), item(&c, 1), item(&c, 2));
    let card = |c: &Controller, i: usize| build_selection_card(&c.layout, &c.analysis, Some(i));
    assert!(card(&c, panel).pinnable && !card(&c, sofa).pinnable && !card(&c, trap).pinnable);
    assert!(selection_actions::apply_pin_for_item(&mut c, panel));
    assert!(c.layout.objects[0].pinned && card(&c, panel).pinned);
    assert!(build_items(&c.layout, None)[panel].pinned);
    assert_eq!(format_constraints_summary(&c.layout), "1 pinned");
    for other in [sofa, trap] {
        assert!(!selection_actions::apply_pin_for_item(&mut c, other));
    }
    assert!(!c.layout.objects[1].pinned && !c.layout.objects[2].pinned);
    // Moved together with others, a pinned panel stays; by itself it can be dragged.
    assert!(group_tools::stays_pinned(&c.layout, &[panel, sofa], Some(sofa), panel));
    assert!(!group_tools::stays_pinned(&c.layout, &[panel], Some(panel), panel));
    // A copy is free to move.
    let src = c.layout.objects[0];
    let added = item_ops::duplicate_objects_in_layout(&mut c.layout, &[src]);
    assert!(!c.layout.objects[added[0]].pinned);
    assert!(selection_actions::apply_pin_for_item(&mut c, panel));
    assert!(!c.layout.objects[0].pinned);
}

#[test]
fn auto_place_says_why_it_has_nothing_to_move() {
    let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
    lay.objects = vec![RoomObject::sized(ObjectKind::Panel10, 2.0, 3.0, 0.1, 0.6)];
    assert_eq!(auto_place_why(&lay), "");
    lay.seat_pinned = true;
    for s in &mut lay.speakers {
        s.pinned = true;
    }
    // A panel that is not pinned is still something to move.
    assert_eq!(auto_place_why(&lay), "");
    lay.objects[0].pinned = true;
    assert_eq!(auto_place_why(&lay), NOTHING_TO_PLACE);
    // With every main speaker off, the panel cannot be placed.
    lay.objects[0].pinned = false;
    for s in &mut lay.speakers {
        s.disabled = !s.role.is_sub();
    }
    assert!(auto_place_why(&lay).contains("needs a main speaker"));
    lay.speakers.clear();
    assert_eq!(auto_place_why(&lay), "There is no speaker in the plan.");
}

#[test]
fn a_move_that_is_interrupted_is_finished_and_can_be_undone() {
    let start = sample_layout();
    let mut target = start.clone();
    target.seat.y += 0.5;
    let mut c = test_controller(start.clone());
    assert!(!c.stop_move_animation());
    c.layout = lerp_layout(&start, &target, 0.5);
    c.move_anim = Some(MoveAnimation {
        start: start.clone(),
        target: target.clone(),
        started_at: Instant::now(),
        duration: Duration::from_millis(700),
        last_analyze: Instant::now(),
        banner_on_finish: None,
    });
    assert!(c.stop_move_animation());
    assert_eq!(c.layout, target);
    assert_eq!(c.undo.undo(target), Some(start));
}

#[test]
fn an_edit_during_a_move_works_on_where_things_are_going() {
    let start = sample_layout();
    let mut target = start.clone();
    target.seat.y += 0.5;
    let mut c = test_controller(start.clone());
    c.layout = lerp_layout(&start, &target, 0.5);
    c.move_anim = Some(MoveAnimation {
        start: start.clone(),
        target: target.clone(),
        started_at: Instant::now(),
        duration: Duration::from_millis(700),
        last_analyze: Instant::now(),
        banner_on_finish: None,
    });
    let ctrl = Rc::new(RefCell::new(c));
    // Deleting the Right speaker while the seat is still on its way.
    let right = 1 + ctrl.borrow().layout.speakers.iter().position(|s| s.role == Role::Right).unwrap();
    selection_actions::remove_items_in_order(&ctrl, vec![right]);
    let c = ctrl.borrow();
    assert!(c.move_anim.is_none());
    assert_eq!(c.layout.seat, target.seat);
    assert!(c.layout.speakers.iter().all(|s| s.role != Role::Right));
}

#[test]
fn a_move_that_an_edit_ends_still_says_what_it_did() {
    let start = sample_layout();
    let mut target = start.clone();
    target.seat.y += 0.5;
    let mut c = test_controller(start.clone());
    c.move_anim = Some(MoveAnimation {
        start,
        target: target.clone(),
        started_at: Instant::now(),
        duration: Duration::from_millis(700),
        last_analyze: Instant::now(),
        banner_on_finish: Some(PlannerTip { kind: 1, text: "Moved.".into(), detail: "".into(), lab_id: -1 }),
    });
    let ctrl = Rc::new(RefCell::new(c));
    // An edit that changes nothing ends it too, with the layout to be saved.
    commit_edit(&ctrl, None, |_| false);
    let c = ctrl.borrow();
    assert!(c.move_anim.is_none() && c.layout == target);
    assert_eq!(c.banner_tip.as_ref().map(|t| t.text.as_str()), Some("Moved."));
}

#[test]
fn a_pinned_panel_at_a_wall_does_not_hold_back_what_moves_with_it() {
    let mut lay = sample_layout();
    let panel = RoomObject { pinned: true, ..RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6) };
    lay.objects = vec![panel, RoomObject::new(ObjectKind::Sofa, 2.0, 3.0)];
    let items = [object_item(&lay, 0), object_item(&lay, 1)];
    let offset = |l: &Layout| group_tools::group_offset(l, &items, Some(items[1]), -0.5, 0.0, &HashMap::new());
    assert_eq!(offset(&lay), (-0.5, 0.0));
    lay.objects[0].pinned = false;
    assert_eq!(offset(&lay), (0.0, 0.0));
}

#[test]
fn moved_panels_glide_to_their_place() {
    let mut from = sample_layout();
    from.objects =
        vec![RoomObject::sized(ObjectKind::Panel10, 1.0, 5.9, 0.6, 0.1), RoomObject::new(ObjectKind::Sofa, 2.0, 3.0)];
    let mut to = from.clone();
    to.objects[0] = RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6);
    let half = lerp_layout(&from, &to, 0.5);
    let (a, b, m) = (from.objects[0].centre(), to.objects[0].centre(), half.objects[0].centre());
    assert!((m.0 - 0.5 * (a.0 + b.0)).abs() < 1e-9 && (m.1 - 0.5 * (a.1 + b.1)).abs() < 1e-9);
    assert_eq!(half.objects[1], from.objects[1]);
    assert_eq!(lerp_layout(&from, &to, 1.0).objects[1], to.objects[1]);
}

#[test]
fn what_auto_place_did_with_the_panels_is_said_in_one_line() {
    assert_eq!(
        panels_moved_text(4, false, 1.83, 84.3, 85.9),
        "Auto-place moved 4 panels: early reflections at the seat 1.8 dB weaker, score 84 → 86."
    );
    assert_eq!(panels_moved_text(1, false, 0.1, 80.0, 80.4), "Auto-place moved 1 panel: score 80 → 80.");
    assert_eq!(
        panels_moved_text(2, true, 0.1, 70.0, 85.0),
        "Auto-place moved seat or speakers and 2 panels: score 70 → 85."
    );
}

#[test]
fn a_moved_wall_panel_keeps_the_height_and_the_air_gap_that_were_set() {
    let _units = test_units::metric();
    // The ceiling slopes down from 2.6 m at the left wall to 1.5 m at the right wall.
    let room = RoomDims::slanted(4.5, 6.0, 1.5, 2.6, sph_core::room::SlopeWall::Left);
    let mut lay = sample_layout();
    lay.room = room;
    lay.clamp_into_room();
    // A 60 cm tall panel on the back wall near the high side, hung at 1.70 m, 10 cm off the wall.
    let set = RoomObject {
        h: 0.60,
        bottom: Some(1.70),
        air_gap: Some(0.10),
        ..RoomObject::sized(ObjectKind::Panel10, 0.2, 5.9, 0.60, 0.10)
    };
    lay.objects = vec![set];
    lay.clamp_into_room();
    let mut c = test_controller(lay);
    let panel = object_item(&c.layout, 0);
    let z = |c: &Controller| item_edits::panel_z(c.layout.room, &c.layout.objects[0]);
    let gap = |c: &Controller| sph_core::mounting::mounting(c.layout.room, &c.layout.objects[0]).gap;
    assert_eq!(c.layout.objects[0], set);
    assert!((z(&c).0 - 1.70).abs() < 1e-9 && (gap(&c) - 0.10).abs() < 1e-9);

    // Dragged along the wall under the low side: it hangs lower there, under the ceiling.
    let (cx, cy) = set.centre();
    for x in [1.5, 2.5, 3.8] {
        apply_item_move(&mut c.layout, panel, x, cy, false);
    }
    let low = z(&c);
    assert!(low.0 < 1.05 && low.1 < room.ceiling_height_at(3.5, 5.9), "{low:?}");
    assert_eq!((c.layout.objects[0].bottom, c.layout.objects[0].air_gap), (Some(1.70), Some(0.10)));
    assert!((gap(&c) - 0.10).abs() < 1e-9);
    // Its card shows where it hangs now.
    let cards = |c: &Controller| {
        build_selected_cards(&c.layout, &c.analysis, &SelectionState::default(), true, false, &HashMap::new())
    };
    assert_eq!(cards(&c)[panel].panel_bottom_text.as_str(), units::field(low.0));
    // Dragged back, it hangs where it was set, with its gap.
    for x in [2.5, 1.5, cx] {
        apply_item_move(&mut c.layout, panel, x, cy, false);
    }
    assert_eq!(c.layout.objects[0], set);
    assert!((z(&c).0 - 1.70).abs() < 1e-9 && (gap(&c) - 0.10).abs() < 1e-9);

    // Pulled off the wall and put back: the same.
    apply_item_move(&mut c.layout, panel, cx, 3.0, false);
    assert!(sph_core::mounting::backing_wall(room, &c.layout.objects[0]).is_none() && gap(&c) == 0.0);
    apply_item_move(&mut c.layout, panel, cx, cy, false);
    assert_eq!(c.layout.objects[0], set);
    assert!((gap(&c) - 0.10).abs() < 1e-9);

    // A lower room and the old height again: the same.
    c.layout.room = RoomDims::slanted(4.5, 6.0, 1.2, 2.0, sph_core::room::SlopeWall::Left);
    c.layout.clamp_into_room();
    assert!(z(&c).0 < 1.3);
    c.layout.room = room;
    c.layout.clamp_into_room();
    assert_eq!(c.layout.objects[0], set);

    // A new width under the low side is an edit of the panel: it then hangs where it is shown.
    apply_item_move(&mut c.layout, panel, 3.8, cy, false);
    let o = c.layout.objects[0];
    let (mx, my, ..) = main_frame(room);
    let (x, y) = (units::field(o.x - mx), units::field(o.y - my));
    assert!(selection_actions::apply_position_for_item(&mut c, panel, &x, &y, "80", &units::field(o.d)));
    let stored = c.layout.objects[0].bottom.unwrap();
    assert!((stored - z(&c).0).abs() < 1e-9 && stored < 1.05, "{stored}");
}

#[test]
fn a_wall_panel_can_be_hung_at_any_height() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    // A 10 cm panel 1.20 m tall on the left wall, hung at the usual height: 0.50 to 1.70 m.
    lay.objects =
        vec![RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60), RoomObject::new(ObjectKind::Bed, 3.0, 4.5)];
    let mut c = test_controller(lay);
    let (panel, bed) = (object_item(&c.layout, 0), object_item(&c.layout, 1));
    let z = |c: &Controller| item_edits::panel_z(c.layout.room, &c.layout.objects[0]);
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
    let cards = |c: &Controller| {
        build_selected_cards(&c.layout, &c.analysis, &SelectionState::default(), true, false, &HashMap::new())
    };
    let shown = cards(&c);
    assert_eq!(shown[panel].panel_bottom_text.as_str(), "50");
    assert_eq!(shown[panel].panel_top_text.as_str(), format!("Top at {}", units::len(1.70)));
    assert!(shown[bed].panel_bottom_text.is_empty() && shown[bed].panel_top_text.is_empty());

    // Typing what the field shows, or something that is not a length, changes nothing.
    assert!(!selection_actions::apply_panel_bottom_for_item(&mut c, panel, "50"));
    assert!(!selection_actions::apply_panel_bottom_for_item(&mut c, panel, "high"));
    assert_eq!(c.layout.objects[0].bottom, None);
    // Only a wall panel has a bottom edge to set.
    assert!(!selection_actions::apply_panel_bottom_for_item(&mut c, bed, "30"));
    assert!(!selection_actions::apply_panel_centre_on_ear(&mut c, bed));
    assert_eq!(c.layout.objects[1].bottom, None);

    // A length with a unit, or a sum.
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "90cm"));
    assert!(near(z(&c), (0.90, 2.10)), "{:?}", z(&c));
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "20+10"));
    assert!(near(z(&c), (0.30, 1.50)), "{:?}", z(&c));
    let shown = cards(&c);
    assert_eq!(shown[panel].panel_bottom_text.as_str(), "30");
    assert_eq!(shown[panel].panel_top_text.as_str(), format!("Top at {}", units::len(1.50)));
    // Too high: its top stops 2 cm under the 2.6 m ceiling. Below the floor: on the floor.
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "240"));
    assert!(near(z(&c), (1.38, 2.58)), "{:?}", z(&c));
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "-50"));
    assert!(near(z(&c), (0.0, 1.20)), "{:?}", z(&c));
    // A length beyond the ceiling itself is still brought back under it, however it is written.
    for (high, low) in [("300", "-300"), ("5m", "-5m"), ("280", "-270"), ("12ft", "-12ft")] {
        assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, high), "{high}");
        assert!(near(z(&c), (1.38, 2.58)), "{high}: {:?}", z(&c));
        assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, low), "{low}");
        assert!(near(z(&c), (0.0, 1.20)), "{low}: {:?}", z(&c));
    }
    // Inches, written out.
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "20in"));
    assert!(near(z(&c), (0.508, 1.708)), "{:?}", z(&c));

    // A new panel height keeps the bottom edge where it was set...
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "120"));
    assert!(selection_actions::apply_height_for_item(&mut c, panel, "60"));
    assert!(near(z(&c), (1.20, 1.80)), "{:?}", z(&c));
    // ...unless the taller panel would then reach the ceiling.
    assert!(selection_actions::apply_height_for_item(&mut c, panel, "150"));
    assert!((c.layout.objects[0].bottom.unwrap() - 1.08).abs() < 1e-9);
    assert!(near(z(&c), (1.08, 2.58)), "{:?}", z(&c));
    // A panel hung at the usual height stays centred there.
    c.layout.objects[0].bottom = None;
    assert!(selection_actions::apply_height_for_item(&mut c, panel, "60"));
    assert_eq!(c.layout.objects[0].bottom, None);
    assert!(near(z(&c), (0.80, 1.40)), "{:?}", z(&c));

    // Centre on ear height: the middle of the panel at the seat's ear height.
    c.layout.seat.z = 1.25;
    assert!(selection_actions::apply_panel_centre_on_ear(&mut c, panel));
    assert!(near(z(&c), (0.95, 1.55)), "{:?}", z(&c));
    assert!(!selection_actions::apply_panel_centre_on_ear(&mut c, panel), "already there");
    // A seat too high or too low to centre on: the panel stops under the ceiling or on the floor.
    c.layout.seat.z = 2.4;
    assert!(selection_actions::apply_panel_centre_on_ear(&mut c, panel));
    assert!(near(z(&c), (1.98, 2.58)), "{:?}", z(&c));
    c.layout.seat.z = 0.2;
    assert!(selection_actions::apply_panel_centre_on_ear(&mut c, panel));
    assert!(near(z(&c), (0.0, 0.60)), "{:?}", z(&c));
    // A panel hung at the usual height that is already centred on the seat stays as it is.
    c.layout.objects[0].bottom = None;
    c.layout.seat.z = 1.10;
    assert!(!selection_actions::apply_panel_centre_on_ear(&mut c, panel));
    assert_eq!(c.layout.objects[0].bottom, None);
    // A panel too tall to centre there stands on the floor.
    c.layout.seat.z = 1.25;
    assert!(selection_actions::apply_height_for_item(&mut c, panel, "255"));
    assert!(selection_actions::apply_panel_bottom_for_item(&mut c, panel, "3"));
    assert!(selection_actions::apply_panel_centre_on_ear(&mut c, panel));
    assert!(near(z(&c), (0.0, 2.55)), "{:?}", z(&c));
    // A panel is at most as tall as the space under the ceiling, so the three numbers on its
    // card always add up: a height that would reach the ceiling is not taken.
    assert!(!selection_actions::apply_height_for_item(&mut c, panel, "260"));
    assert!(selection_actions::apply_height_for_item(&mut c, panel, "258"));
    let shown = cards(&c);
    assert_eq!(shown[panel].height_text.as_str(), "258");
    assert_eq!(shown[panel].panel_bottom_text.as_str(), "0");
    assert_eq!(shown[panel].panel_top_text.as_str(), format!("Top at {}", units::len(2.58)));
    // A panel saved taller than that shows the height it has under the ceiling.
    c.layout.objects[0].h = 2.6;
    assert_eq!(cards(&c)[panel].height_text.as_str(), "258");
    // Every edit leaves the layout as clamping it would.
    let mut clamped = c.layout.clone();
    clamped.clamp_into_room();
    assert_eq!(clamped.objects, c.layout.objects);
}
