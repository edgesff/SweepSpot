//! Several objects at once: when the group card is shown, its title and fields, its edits,
//! disabling, deleting and dragging a selection together, and its objects' own cards.

use super::group_tools::*;
use super::item_edits::toggle_disable_selected;
use super::*;
use crate::PlannerGroup;

// Where each object of [`group_layout`] is in `Layout::objects`.
const LEFT_A: usize = 0;
const LEFT_B: usize = 1;
const FRONT: usize = 2;
const RIGHT: usize = 3;
const CLOUD_A: usize = 4;
const CLOUD_B: usize = 5;
const SOFFIT: usize = 6;
const SOFA_A: usize = 7;
const SOFA_B: usize = 8;
const RUG: usize = 9;
const DOOR_A: usize = 10;
const DOOR_B: usize = 11;
const WINDOW: usize = 12;
const LOOSE: usize = 13;

/// The sample room (4.5 m × 6 m) with four 10 cm wall panels on three walls, two ceiling
/// panels, a soffit trap, two sofas, a rug, two doors, a window and a 10 cm panel standing in
/// the room.
fn group_layout() -> Layout {
    let mut lay = sample_layout();
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60),
        RoomObject::sized(ObjectKind::Panel10, 0.0, 3.0, 0.10, 0.60),
        RoomObject::sized(ObjectKind::Panel10, 2.0, 0.0, 0.60, 0.10),
        RoomObject::sized(ObjectKind::Panel10, 4.4, 2.0, 0.10, 0.60),
        RoomObject::ceiling_panel(ObjectKind::Panel10, 1.5, 2.5, true),
        RoomObject::ceiling_panel(ObjectKind::Panel10, 3.0, 2.5, true),
        RoomObject::new(ObjectKind::Soffit, 4.0, 5.6),
        RoomObject::new(ObjectKind::Sofa, 2.25, 4.6),
        RoomObject::new(ObjectKind::Sofa, 2.25, 2.0),
        RoomObject::new(ObjectKind::Rug, 2.25, 3.2),
        RoomObject::new(ObjectKind::Door, 0.45, 5.0),
        RoomObject::new(ObjectKind::Door, 1.2, 5.5),
        RoomObject::new(ObjectKind::Window, 3.0, 0.1),
        RoomObject::sized(ObjectKind::Panel10, 1.2, 1.6, 0.10, 0.60),
    ];
    lay.clamp_into_room();
    lay
}

/// A controller for `layout` with the objects `objects` selected, in that order.
fn selecting(layout: Layout, objects: &[usize]) -> Controller {
    let mut c = test_controller(layout);
    select(&mut c, objects);
    c
}

fn select(c: &mut Controller, objects: &[usize]) {
    c.selection.clear();
    for &k in objects {
        c.selection.toggle_item(object_item(&c.layout, k));
    }
}

fn group(c: &Controller) -> PlannerGroup {
    build_group(&c.layout, &c.selection)
}

/// Which of the group card's fields are offered, as one line.
fn offered(g: &PlannerGroup) -> String {
    [
        (g.has_thickness, "thickness"),
        (g.has_thickness_choice, "choice"),
        (g.has_air_gap, "gap"),
        (g.has_panel_type, "type"),
        (g.has_size, "size"),
        (g.has_height, "height"),
        (g.has_grid, "grid"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| *name)
    .collect::<Vec<_>>()
    .join(" ")
}

#[test]
fn the_group_card_is_shown_for_two_or_more_objects_and_nothing_else() {
    let mut c = selecting(group_layout(), &[SOFA_A, LEFT_A]);
    let card = build_group_card(&c.layout, &c.selection);
    assert_eq!((card.group.count, card.hint), (2, false));
    assert_eq!(card.group.first_item, object_item(&c.layout, SOFA_A) as i32);
    // Ceiling panels only: the card they had before.
    select(&mut c, &[CLOUD_A, CLOUD_B]);
    let g = group(&c);
    assert_eq!((g.count, g.title.as_str(), g.has_grid), (2, "2 ceiling panels", true));

    // The seat, a main speaker or a subwoofer in the selection: no card, and the note instead.
    for other in [0, 1, 3] {
        select(&mut c, &[SOFA_A, LEFT_A]);
        c.selection.toggle_item(other);
        let card = build_group_card(&c.layout, &c.selection);
        assert_eq!((card.group.count, card.hint), (0, true), "with item {other}");
        assert!(selected_objects(&c.layout, &c.selection).is_none());
    }
    // The seat and a speaker without any object: the same.
    c.selection.clear();
    c.selection.toggle_item(0);
    c.selection.toggle_item(1);
    let card = build_group_card(&c.layout, &c.selection);
    assert_eq!((card.group.count, card.hint), (0, true));

    // One item or none: neither card nor note.
    for items in [vec![], vec![0], vec![object_item(&c.layout, SOFA_A)]] {
        c.selection.clear();
        items.iter().for_each(|&i| c.selection.toggle_item(i));
        let card = build_group_card(&c.layout, &c.selection);
        assert_eq!((card.group.count, card.hint), (0, false), "{items:?}");
    }
}

#[test]
fn the_group_card_is_named_after_what_is_selected() {
    let mut c = test_controller(group_layout());
    let mut title = |objects: &[usize]| {
        select(&mut c, objects);
        let g = group(&c);
        format!("{} / {}", g.title, g.noun)
    };
    assert_eq!(title(&[LEFT_A, LEFT_B, FRONT, RIGHT]), "4 wall panels / panels");
    assert_eq!(title(&[CLOUD_A, CLOUD_B]), "2 ceiling panels / panels");
    assert_eq!(title(&[SOFA_A, SOFA_B]), "2 sofas / items");
    assert_eq!(title(&[DOOR_A, DOOR_B]), "2 doors / items");
    assert_eq!(title(&[LEFT_A, SOFFIT]), "2 treatment pieces / pieces");
    assert_eq!(title(&[LEFT_A, FRONT, CLOUD_A, CLOUD_B]), "4 treatment pieces / pieces");
    assert_eq!(title(&[SOFA_A, LEFT_A]), "2 items / items");
    assert_eq!(title(&[DOOR_A, WINDOW]), "2 items / items");
    assert_eq!(title(&[SOFA_A, RUG, DOOR_A]), "3 items / items");
    // Wall panels of different thicknesses are still wall panels.
    c.layout.objects[LEFT_B] = RoomObject::sized(ObjectKind::Panel5, 0.0, 3.0, 0.05, 0.60);
    select(&mut c, &[LEFT_A, LEFT_B]);
    assert_eq!(group(&c).title.as_str(), "2 wall panels");
}

#[test]
fn the_group_card_offers_the_fields_every_selected_object_has() {
    let _units = test_units::metric();
    let mut c = test_controller(group_layout());
    let mut fields = |objects: &[usize]| {
        select(&mut c, objects);
        offered(&group(&c))
    };
    // Three 10 cm wall panels, each on a side wall.
    assert_eq!(fields(&[LEFT_A, LEFT_B, RIGHT]), "choice gap type size height");
    // With one on the front wall, whose width is its length and not its thickness: no sizes.
    assert_eq!(fields(&[LEFT_A, LEFT_B, FRONT, RIGHT]), "choice gap type height");
    // Wall panels with ceiling panels, a panel with a soffit trap: the panel type only.
    assert_eq!(fields(&[LEFT_A, FRONT, CLOUD_A, CLOUD_B]), "type");
    assert_eq!(fields(&[LEFT_A, SOFFIT]), "type");
    // Furniture of one kind: its sizes. Rugs have no height to set; doors do.
    assert_eq!(fields(&[SOFA_A, SOFA_B]), "size height");
    assert_eq!(fields(&[DOOR_A, DOOR_B]), "size height");
    // Different kinds: only what the card always has.
    assert_eq!(fields(&[SOFA_A, LEFT_A]), "");
    assert_eq!(fields(&[DOOR_A, WINDOW]), "");
    assert_eq!(fields(&[SOFA_A, RUG]), "");
    // Ceiling panels: as before, and their width and length.
    assert_eq!(fields(&[CLOUD_A, CLOUD_B]), "thickness gap type size grid");
    // A wall panel that is not on a wall has no air gap to set, so the group has none.
    assert_eq!(fields(&[LEFT_A, LOOSE]), "choice type size height");

    // The labels are those of the objects' own cards.
    select(&mut c, &[LEFT_A, LEFT_B]);
    let g = group(&c);
    assert_eq!((g.depth_label.as_str(), g.height_label.as_str()), ("DEPTH", "PANEL HEIGHT"));
    select(&mut c, &[SOFA_A, SOFA_B]);
    assert_eq!(group(&c).height_label.as_str(), "HEIGHT");
    select(&mut c, &[CLOUD_A, CLOUD_B]);
    assert_eq!(group(&c).depth_label.as_str(), "LENGTH");
    c.layout.objects[DOOR_A] = RoomObject::new(ObjectKind::Window, 1.5, 0.1);
    select(&mut c, &[DOOR_A, WINDOW]);
    let g = group(&c);
    assert_eq!((offered(&g).as_str(), g.height_label.as_str()), ("size height", "TOP"));

    // Wall panels of 5 cm and of 10 cm are two kinds: no sizes, and no one thickness chosen.
    c.layout.objects[LEFT_B] = RoomObject::sized(ObjectKind::Panel5, 0.0, 3.0, 0.05, 0.60);
    select(&mut c, &[LEFT_A, LEFT_B]);
    let g = group(&c);
    assert_eq!((offered(&g).as_str(), g.thickness_choice_index), ("choice gap type", -1));
}

#[test]
fn a_field_shows_the_shared_value_or_mixed() {
    let _units = test_units::metric();
    let mut lay = group_layout();
    let id = lay.add_panel_type("Hard board");
    let mut c = selecting(lay, &[LEFT_A, LEFT_B, FRONT, RIGHT]);
    let g = group(&c);
    assert_eq!((g.air_gap_text.as_str(), g.panel_type_index, g.thickness_choice_index), ("0 cm", 0, 1));
    // Three stand along the side walls and one along the front wall: no sizes for all four.
    assert_eq!((g.width_text.as_str(), g.depth_text.as_str()), ("", ""));
    let own = build_selection_card(&c.layout, &c.analysis, Some(object_item(&c.layout, LEFT_A)));
    assert_eq!(g.height_text.as_str(), own.height);
    // Fields the card does not have show nothing.
    assert_eq!(g.thickness_text.as_str(), "");

    select(&mut c, &[LEFT_A, LEFT_B]);
    let g = group(&c);
    let own = build_selection_card(&c.layout, &c.analysis, Some(object_item(&c.layout, LEFT_A)));
    assert_eq!((g.width_text.as_str(), g.depth_text.as_str()), (own.z.as_str(), own.depth.as_str()));

    c.layout.objects[LEFT_B].air_gap = Some(0.05);
    c.layout.objects[LEFT_B].panel_type = Some(id);
    c.layout.objects[LEFT_B].h = 0.77;
    let g = group(&c);
    assert_eq!((g.air_gap_text.as_str(), g.panel_type_index, g.height_text.as_str()), (MIXED, -1, MIXED));
    // Typing "mixed" back changes nothing.
    let before = c.layout.clone();
    assert!(!edit(&mut c, |c| apply_group_air_gap(c, MIXED)));
    assert!(!edit(&mut c, |c| apply_group_height(c, MIXED)));
    assert!(!edit(&mut c, |c| apply_group_size(c, &g.width_text, &g.depth_text)));
    assert_eq!(c.layout, before);
}

#[test]
fn an_air_gap_and_a_panel_type_go_to_four_wall_panels_in_one_undo_step() {
    let _units = test_units::metric();
    let mut lay = group_layout();
    let id = lay.add_panel_type("Hard board");
    let start = lay.clone();
    let walls = [LEFT_A, LEFT_B, FRONT, RIGHT];
    let mut c = selecting(lay, &walls);

    assert!(edit(&mut c, |c| apply_group_air_gap(c, "5")));
    for k in walls {
        assert!((c.layout.objects[k].air_gap.unwrap() - 0.05).abs() < 1e-9, "panel {k}");
    }
    assert_eq!(group(&c).air_gap_text.as_str(), "5 cm");
    // What the field shows typed again: no edit and no undo step.
    assert!(!edit(&mut c, |c| apply_group_air_gap(c, "5 cm")));
    // The other objects keep theirs.
    assert_eq!(c.layout.objects[CLOUD_A..], start.objects[CLOUD_A..]);
    undo(&mut c);
    assert_eq!(c.layout, start);

    assert!(edit(&mut c, |c| apply_group_panel_type(c, 1)));
    assert!(walls.iter().all(|&k| c.layout.objects[k].panel_type == Some(id)));
    assert_eq!(group(&c).panel_type_index, 1);
    assert!(!edit(&mut c, |c| apply_group_panel_type(c, 1)));
    assert!(!edit(&mut c, |c| apply_group_panel_type(c, 7)));
    undo(&mut c);
    assert_eq!(c.layout, start);
    assert!(!c.undo.can_undo());

    // A group without the field takes no value for it.
    select(&mut c, &[SOFA_A, LEFT_A]);
    assert!(!edit(&mut c, |c| apply_group_air_gap(c, "5")));
    assert!(!edit(&mut c, |c| apply_group_panel_type(c, 1)));
    assert!(!edit(&mut c, |c| apply_group_thickness(c, "5")));
    assert!(!edit(&mut c, |c| apply_group_thickness_choice(c, 2)));
    assert!(!edit(&mut c, |c| apply_group_size(c, "1", "1")));
    assert!(!edit(&mut c, |c| apply_group_height(c, "1")));
    // A soffit trap with a panel takes the panel type, in one step.
    select(&mut c, &[SOFFIT, LEFT_A]);
    assert!(edit(&mut c, |c| apply_group_panel_type(c, 1)));
    assert_eq!((c.layout.objects[SOFFIT].panel_type, c.layout.objects[LEFT_A].panel_type), (Some(id), Some(id)));
    undo(&mut c);
    assert_eq!(c.layout, start);

    // The entry after the types adds the ready-made diffuser to all of them, in one step; a
    // group without the field does not get the type.
    select(&mut c, &walls);
    assert!(edit(&mut c, |c| apply_group_panel_type(c, 2)));
    let basic = c.layout.basic_diffuser().expect("the type was added");
    assert!(walls.iter().all(|&k| c.layout.objects[k].panel_type == Some(basic)));
    undo(&mut c);
    assert_eq!(c.layout, start);
    select(&mut c, &[SOFA_A, LEFT_A]);
    assert!(!edit(&mut c, |c| apply_group_panel_type(c, 2)));
    assert_eq!(c.layout, start);
}

#[test]
fn sizes_a_height_and_a_thickness_go_to_every_object_of_one_kind() {
    let _units = test_units::metric();
    let start = group_layout();
    let mut c = selecting(start.clone(), &[SOFA_A, SOFA_B]);
    let g = group(&c);
    let sofas = |c: &Controller| [c.layout.objects[SOFA_A], c.layout.objects[SOFA_B]];

    // A width typed, the depth left as it was shown: only the width changes, the left edges stay.
    assert!(edit(&mut c, |c| apply_group_size(c, "137", &g.depth_text)));
    for (now, was) in sofas(&c).iter().zip([start.objects[SOFA_A], start.objects[SOFA_B]]) {
        assert_eq!((now.w, now.d, now.x, now.y), (1.37, was.d, was.x, was.y));
    }
    assert_eq!(group(&c).width_text.as_str(), units::field(1.37));
    undo(&mut c);
    assert_eq!(c.layout, start);
    // A bare 83 is centimetres, as on a single card.
    assert!(edit(&mut c, |c| apply_group_size(c, &g.width_text, "83")));
    assert!(sofas(&c).iter().all(|o| (o.d - 0.83).abs() < 1e-9));
    undo(&mut c);
    // No length, or one no single card would take: nothing changes.
    assert!(!edit(&mut c, |c| apply_group_size(c, "wide", &g.depth_text)));
    assert!(!edit(&mut c, |c| apply_group_size(c, "1", &g.depth_text)));
    assert!(!edit(&mut c, |c| apply_group_size(c, &g.width_text, &g.depth_text)));
    assert_eq!(c.layout, start);

    // Height: both sofas, one undo step.
    assert!(edit(&mut c, |c| apply_group_height(c, "57")));
    assert!(sofas(&c).iter().all(|o| (o.height() - 0.57).abs() < 1e-9));
    assert_eq!(group(&c).height_text.as_str(), units::field(0.57));
    assert!(!edit(&mut c, |c| apply_group_height(c, &units::field(0.57))));
    assert!(!edit(&mut c, |c| apply_group_height(c, "tall")));
    undo(&mut c);
    assert_eq!(c.layout, start);

    // Wall panels: the choice of 5, 10 or 15 cm, as on their own cards (each stays on its wall).
    let walls = [LEFT_A, LEFT_B, FRONT, RIGHT];
    select(&mut c, &walls);
    assert!(edit(&mut c, |c| apply_group_thickness_choice(c, 2)));
    assert!(walls.iter().all(|&k| c.layout.objects[k].kind == ObjectKind::Panel15));
    let g = group(&c);
    assert_eq!((g.thickness_choice_index, g.has_air_gap), (2, true));
    let mut alone = selecting(start.clone(), &walls);
    for k in walls {
        let idx = object_item(&alone.layout, k);
        assert!(item_ops::apply_panel_thickness(&mut alone, idx, 2));
    }
    assert_eq!(c.layout, alone.layout);
    assert!(!edit(&mut c, |c| apply_group_thickness_choice(c, 2)));
    assert!(!edit(&mut c, |c| apply_group_thickness_choice(c, 5)));
    undo(&mut c);
    assert_eq!(c.layout, start);
    // Their height, each hanging as before.
    assert!(edit(&mut c, |c| apply_group_height(c, "90 cm")));
    assert!(walls.iter().all(|&k| (shown_height(c.layout.room, &c.layout.objects[k]) - 0.9).abs() < 1e-9));
    undo(&mut c);
    assert_eq!(c.layout, start);
}

#[test]
fn a_mixed_selection_of_objects_is_disabled_enabled_and_deleted_together() {
    let start = group_layout();
    let picked = [SOFA_A, LEFT_A, DOOR_A, CLOUD_A];
    let mut c = selecting(start.clone(), &picked);
    let disabled = |c: &Controller| picked.map(|k| c.layout.objects[k].disabled);

    assert!(edit(&mut c, toggle_disable_selected));
    assert_eq!(disabled(&c), [true; 4]);
    assert!(group(&c).all_disabled);
    undo(&mut c);
    assert_eq!(c.layout, start);
    // One of them off already: the others follow, then all come back on.
    c.layout.objects[DOOR_A].disabled = true;
    assert!(!group(&c).all_disabled);
    assert!(edit(&mut c, toggle_disable_selected));
    assert_eq!(disabled(&c), [true; 4]);
    assert!(edit(&mut c, toggle_disable_selected));
    assert_eq!(disabled(&c), [false; 4]);
    assert_eq!(c.layout, start);

    // Delete: all four in one undo step, and nothing is selected afterwards.
    while c.undo.can_undo() {
        undo(&mut c);
    }
    c.layout = start.clone();
    let items: Vec<usize> = c.selection.items().to_vec();
    assert!(edit(&mut c, |c| selection_actions::remove_items(c, &items)));
    assert_eq!(c.layout.objects.len(), start.objects.len() - 4);
    let left: Vec<RoomObject> =
        start.objects.iter().enumerate().filter(|(k, _)| !picked.contains(k)).map(|(_, o)| *o).collect();
    assert_eq!(c.layout.objects, left);
    assert!(c.selection.is_empty() && group(&c).count == 0);
    undo(&mut c);
    assert_eq!(c.layout, start);
    assert!(!c.undo.can_undo());
}

#[test]
fn the_arrow_keys_still_move_every_selected_item() {
    let start = group_layout();
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    c.selection.toggle_item(0);
    assert!(edit(&mut c, |c| selection_actions::nudge_selection(c, 0.05, -0.05)));
    for k in [SOFA_A, RUG] {
        let (a, b) = (start.objects[k], c.layout.objects[k]);
        assert!((b.x - a.x - 0.05).abs() < 1e-9 && (b.y - a.y + 0.05).abs() < 1e-9);
    }
    assert!((c.layout.seat.x - start.seat.x - 0.05).abs() < 1e-9);
    undo(&mut c);
    assert_eq!(c.layout, start);
}

#[test]
fn the_arrow_keys_stop_a_group_of_objects_together_at_a_wall() {
    // Two ceiling panels side by side, the left one 3 cm from the left wall.
    let mut start = group_layout();
    start.objects[CLOUD_A].x = 0.03;
    let mut c = selecting(start.clone(), &[CLOUD_A, CLOUD_B]);
    // One press of 10 cm to the left: both go the 3 cm there are, as when they are dragged.
    assert!(edit(&mut c, |c| selection_actions::nudge_selection(c, -0.10, 0.0)));
    let (a, b) = (c.layout.objects[CLOUD_A], c.layout.objects[CLOUD_B]);
    assert!(a.x.abs() < 1e-9 && (b.x - start.objects[CLOUD_B].x + 0.03).abs() < 1e-9, "{} {}", a.x, b.x);
    // Further presses move neither: they keep their places among themselves.
    assert!(!edit(&mut c, |c| selection_actions::nudge_selection(c, -0.10, 0.0)));
    assert!(!edit(&mut c, |c| selection_actions::nudge_selection(c, -0.10, 0.0)));
    assert!((c.layout.objects[CLOUD_B].x - b.x).abs() < 1e-9);
    // Along the wall they go on, and one undo step takes back one press.
    assert!(edit(&mut c, |c| selection_actions::nudge_selection(c, -0.10, 0.05)));
    assert!((c.layout.objects[CLOUD_A].y - a.y - 0.05).abs() < 1e-9);
    assert!((c.layout.objects[CLOUD_B].y - b.y - 0.05).abs() < 1e-9);
    undo(&mut c);
    undo(&mut c);
    assert_eq!(c.layout, start);
    assert!(!c.undo.can_undo());
}

#[test]
fn an_object_locked_on_an_axis_does_not_stop_the_group_on_it() {
    // A sofa against the right wall, locked across the room, and a rug with room to its right.
    let mut start = group_layout();
    start.objects[SOFA_A].x = 4.5 - start.objects[SOFA_A].w;
    let (sofa, rug) = (start.objects[SOFA_A], start.objects[RUG]);
    assert!(rug.x + rug.w + 0.30 <= 4.5);
    let step = |lay: &Layout, k: usize| {
        let (a, b) = (start.objects[k], lay.objects[k]);
        (((b.x - a.x) * 1e6).round() / 1e6, ((b.y - a.y) * 1e6).round() / 1e6)
    };
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    let (sofa_item, rug_item) = (object_item(&c.layout, SOFA_A), object_item(&c.layout, RUG));
    c.axis_locks.insert(sofa_item, (true, false));

    // Dragged to the right, the rug goes all the way; the sofa follows along the room only.
    c.selection.press_item(rug_item);
    c.drag_start_layout = Some(start.clone());
    let (x, y) = rug.centre();
    move_dragged(&mut c, rug_item, x + 0.30, y - 0.20);
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((0.0, -0.20), (0.30, -0.20)));
    // The arrow keys follow the same rule.
    c.layout = start.clone();
    c.drag_start_layout = None;
    assert!(selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((0.0, 0.0), (0.05, 0.0)));
    // Without the lock the sofa at the wall stops both.
    c.layout = start.clone();
    c.axis_locks.clear();
    assert!(!selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!(c.layout.objects[SOFA_A], sofa);
}

#[test]
fn a_size_typed_on_its_own_card_keeps_a_wall_panel_on_its_wall() {
    let _units = test_units::metric();
    let mut c = test_controller(group_layout());
    let item = object_item(&c.layout, RIGHT);
    let mounted = |c: &Controller| sph_core::mounting::backing_wall(c.layout.room, &c.layout.objects[RIGHT]);
    // A thinner panel on the right wall, its place left as the card shows it: the edge on the
    // wall stays, as with the same size typed on the group card.
    let own = build_selection_card(&c.layout, &c.analysis, Some(item));
    assert!(selection_actions::apply_position_for_item(&mut c, item, &own.x, &own.y, "5", &own.depth));
    let o = c.layout.objects[RIGHT];
    assert!((o.x - 4.45).abs() < 1e-9 && (o.w - 0.05).abs() < 1e-9 && o.kind == ObjectKind::Panel5, "{o:?}");
    assert_eq!(mounted(&c), Some(Wall::Right));
    // Thicker again.
    let own = build_selection_card(&c.layout, &c.analysis, Some(item));
    assert!(selection_actions::apply_position_for_item(&mut c, item, &own.x, &own.y, "15", &own.depth));
    let o = c.layout.objects[RIGHT];
    assert!((o.x - 4.35).abs() < 1e-9 && o.kind == ObjectKind::Panel15, "{o:?}");
    assert_eq!(mounted(&c), Some(Wall::Right));
    // A place typed for it is where it goes.
    let own = build_selection_card(&c.layout, &c.analysis, Some(item));
    assert!(selection_actions::apply_position_for_item(&mut c, item, &units::field(3.0), &own.y, "5", &own.depth));
    assert!((c.layout.objects[RIGHT].x - 3.0).abs() < 1e-9);
    assert_eq!(mounted(&c), None);

    // A panel on the back wall keeps its back edge.
    let back = RoomObject::sized(ObjectKind::Panel10, 2.0, 5.9, 0.60, 0.10);
    c.layout.objects[RIGHT] = back;
    let own = build_selection_card(&c.layout, &c.analysis, Some(item));
    assert!(selection_actions::apply_position_for_item(&mut c, item, &own.x, &own.y, &own.z, "5"));
    let o = c.layout.objects[RIGHT];
    assert!((o.y - 5.95).abs() < 1e-9 && (o.d - 0.05).abs() < 1e-9, "{o:?}");
    assert_eq!(mounted(&c), Some(Wall::Back));
}

#[test]
fn a_card_entered_unchanged_leaves_a_wall_panel_near_its_wall_where_it_is() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    lay.room = RoomDims::new(4.05, 4.05, 2.6);
    lay.objects = vec![RoomObject::sized(ObjectKind::Panel10, 3.95, 2.0, 0.10, 0.60)];
    let mut c = test_controller(lay);
    let item = object_item(&c.layout, 0);
    // Panels a few millimetres off the right and the back wall still count as mounted there.
    // Entering what the card shows moves neither of them, not even by a rounding step.
    for k in 1..=30 {
        let off = 0.001 * k as f64;
        let right = RoomObject::sized(ObjectKind::Panel10, 3.95 - off, 2.0, 0.10, 0.60);
        let back = RoomObject::sized(ObjectKind::Panel10, 2.0, 3.95 - off, 0.60, 0.10);
        for o in [right, back] {
            c.layout.objects[0] = o;
            assert!(sph_core::mounting::backing_wall(c.layout.room, &o).is_some(), "{o:?}");
            let own = build_selection_card(&c.layout, &c.analysis, Some(item));
            assert!(!selection_actions::apply_position_for_item(&mut c, item, &own.x, &own.y, &own.z, &own.depth));
            assert_eq!(c.layout.objects[0], o);
        }
    }
}

#[test]
fn the_live_map_follows_a_drag_that_moves_the_seat_or_a_speaker() {
    let mut c = selecting(group_layout(), &[CLOUD_A, CLOUD_B]);
    let cloud = object_item(&c.layout, CLOUD_A);
    // The map of where the seat sounds best depends on the speakers.
    c.map_mode = 0;
    assert_eq!(c.current_map_kind(), Some(MapKind::Seat));
    // Ceiling panels alone: the map waits for the end of the drag, as for any object.
    assert!(!drag_needs_heatmap(&c, cloud));
    // The seat goes along: it is not what this map depends on.
    c.selection.toggle_item(0);
    assert!(!drag_needs_heatmap(&c, cloud));
    // A speaker goes along: the map follows, as when the speaker itself is dragged.
    c.selection.toggle_item(1);
    assert!(drag_needs_heatmap(&c, cloud));
    assert!(drag_needs_heatmap(&c, 1));
    // A floor object dragged in that selection takes the speaker along as well.
    c.selection.toggle_item(object_item(&c.layout, SOFA_A));
    assert!(drag_needs_heatmap(&c, object_item(&c.layout, SOFA_A)));
    // A pinned speaker stays where it is, so the map waits; dragged itself it moves.
    c.layout.speakers[0].pinned = true;
    assert!(!drag_needs_heatmap(&c, object_item(&c.layout, SOFA_A)));
    assert!(drag_needs_heatmap(&c, 1));
    c.layout.speakers[0].pinned = false;
    // A panel that is not one of the selected items moves alone.
    c.selection.toggle_item(cloud);
    assert!(!drag_needs_heatmap(&c, cloud));
    // No map shown: nothing to follow.
    c.selection.toggle_item(cloud);
    c.map_mode = MAP_OFF;
    assert!(!drag_needs_heatmap(&c, cloud) && !drag_needs_heatmap(&c, 1));
}

#[test]
fn dragging_a_selected_object_moves_the_selected_objects_with_it() {
    let start = group_layout();
    let centre = |lay: &Layout, k: usize| lay.objects[k].centre();
    let step = |lay: &Layout, k: usize| {
        let (a, b) = (centre(&start, k), centre(lay, k));
        (((b.0 - a.0) * 1e6).round() / 1e6, ((b.1 - a.1) * 1e6).round() / 1e6)
    };
    let drag = |c: &mut Controller, k: usize, dx: f64, dy: f64| {
        let idx = object_item(&c.layout, k);
        c.selection.press_item(idx);
        if c.drag_start_layout.is_none() {
            c.drag_start_layout = Some(c.layout.clone());
        }
        let (x, y) = centre(&start, k);
        move_dragged(c, idx, x + dx, y + dy);
    };

    // A sofa and a rug: the same step for both, and nothing else moves.
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    drag(&mut c, RUG, 0.30, -0.20);
    assert_eq!(c.selection.len(), 2);
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((0.30, -0.20), (0.30, -0.20)));
    // Each move starts from where the drag began.
    drag(&mut c, RUG, -0.10, 0.0);
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((-0.10, 0.0), (-0.10, 0.0)));
    // At a wall both stop: they keep their places among themselves.
    drag(&mut c, RUG, 9.0, 9.0);
    assert_eq!(step(&c.layout, SOFA_A), step(&c.layout, RUG));
    let (sofa, rug) = (c.layout.objects[SOFA_A], c.layout.objects[RUG]);
    let (right, back) = ((sofa.x + sofa.w).max(rug.x + rug.w), (sofa.y + sofa.d).max(rug.y + rug.d));
    assert!((right - 4.5).abs() < 1e-9 && (back - 6.0).abs() < 1e-9, "{right} {back}");
    for (k, o) in c.layout.objects.iter().enumerate() {
        assert!(k == SOFA_A || k == RUG || *o == start.objects[k], "object {k} moved");
    }
    // The drag is one undo step, as its end makes it.
    let before = c.drag_start_layout.take().unwrap();
    c.push_undo_step(before);
    undo(&mut c);
    assert_eq!(c.layout, start);
    assert!(!c.undo.can_undo());

    // Panels on the left wall and the right wall slide along their walls together; across the
    // room neither can go, so neither does.
    let mut c = selecting(start.clone(), &[LEFT_A, RIGHT]);
    drag(&mut c, LEFT_A, 0.40, 0.25);
    assert_eq!((step(&c.layout, LEFT_A), step(&c.layout, RIGHT)), ((0.0, 0.25), (0.0, 0.25)));
    assert!(sph_core::mounting::backing_wall(c.layout.room, &c.layout.objects[LEFT_A]).is_some());
    assert!(sph_core::mounting::backing_wall(c.layout.room, &c.layout.objects[RIGHT]).is_some());
    // Panels on the left wall and the front wall: into their walls neither goes; away from them
    // both go by the same step, as each would when dragged alone.
    let mut c = selecting(start.clone(), &[LEFT_A, FRONT]);
    drag(&mut c, FRONT, -0.40, -0.25);
    assert_eq!((step(&c.layout, LEFT_A), step(&c.layout, FRONT)), ((0.0, 0.0), (0.0, 0.0)));
    drag(&mut c, FRONT, 0.40, 0.25);
    assert_eq!((step(&c.layout, LEFT_A), step(&c.layout, FRONT)), ((0.40, 0.25), (0.40, 0.25)));

    // An object with a locked axis stays on it.
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    c.axis_locks.insert(object_item(&c.layout, SOFA_A), (true, false));
    drag(&mut c, RUG, 0.30, -0.20);
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((0.0, -0.20), (0.30, -0.20)));

    // An object that is the only selected item moves alone.
    let mut c = selecting(start.clone(), &[RUG]);
    drag(&mut c, RUG, 0.30, -0.20);
    assert_eq!((step(&c.layout, SOFA_A), step(&c.layout, RUG)), ((0.0, 0.0), (0.30, -0.20)));
}

/// How far item `idx` of `lay` is from its place in `start`, m, rounded to 1 µm.
fn item_step(start: &Layout, lay: &Layout, idx: usize) -> (f64, f64) {
    let (a, b) = (item_place(start, idx).unwrap(), item_place(lay, idx).unwrap());
    (((b.0 - a.0) * 1e6).round() / 1e6, ((b.1 - a.1) * 1e6).round() / 1e6)
}

/// Drag item `idx` to `(dx, dy)` from its place in `start`, as the plan does: the press keeps
/// the selection, and the layout when the drag began is kept until its end.
fn drag_item(c: &mut Controller, start: &Layout, idx: usize, dx: f64, dy: f64) {
    c.selection.press_item(idx);
    if c.drag_start_layout.is_none() {
        c.drag_start_layout = Some(c.layout.clone());
    }
    let (x, y) = item_place(start, idx).unwrap();
    move_dragged(c, idx, x + dx, y + dy);
}

#[test]
fn dragging_any_selected_item_moves_everything_selected() {
    let start = group_layout();
    let (sofa, rug) = (object_item(&start, SOFA_A), object_item(&start, RUG));
    let selected = [0, 1, sofa, rug];
    // The seat, the left speaker, a sofa and a rug: whichever of them is dragged, all four go
    // by the same step, and nothing else moves.
    for dragged in selected {
        let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
        c.selection.toggle_item(0);
        c.selection.toggle_item(1);
        drag_item(&mut c, &start, dragged, 0.20, -0.10);
        assert_eq!(c.selection.len(), 4);
        for i in selected {
            assert_eq!(item_step(&start, &c.layout, i), (0.20, -0.10), "item {i}, dragged {dragged}");
        }
        for i in (0..item_count(&start)).filter(|i| !selected.contains(i)) {
            assert_eq!(item_step(&start, &c.layout, i), (0.0, 0.0), "item {i}, dragged {dragged}");
        }
        // Each move starts from where the drag began.
        drag_item(&mut c, &start, dragged, -0.10, 0.0);
        for i in selected {
            assert_eq!(item_step(&start, &c.layout, i), (-0.10, 0.0), "item {i}, dragged {dragged}");
        }
        // The drag is one undo step, as its end makes it.
        let before = c.drag_start_layout.take().unwrap();
        c.push_undo_step(before);
        undo(&mut c);
        assert_eq!(c.layout, start);
        assert!(!c.undo.can_undo());
    }

    // At a wall the selected objects stop together, with the seat dragged as with one of them.
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    c.selection.toggle_item(0);
    drag_item(&mut c, &start, 0, 9.0, 9.0);
    assert_eq!(item_step(&start, &c.layout, sofa), item_step(&start, &c.layout, rug));
    let (a, b) = (c.layout.objects[SOFA_A], c.layout.objects[RUG]);
    let (right, back) = ((a.x + a.w).max(b.x + b.w), (a.y + a.d).max(b.y + b.d));
    assert!((right - 4.5).abs() < 1e-9 && (back - 6.0).abs() < 1e-9, "{right} {back}");

    // The seat is kept inside the room by its own rule: with the rug locked across the room
    // nothing stops the move there, and the seat ends where it does when it is dragged alone.
    let mut alone = start.clone();
    apply_item_move(&mut alone, 0, start.seat.x - 9.0, start.seat.y, false);
    let mut c = selecting(start.clone(), &[RUG]);
    c.selection.toggle_item(0);
    c.axis_locks.insert(rug, (true, false));
    drag_item(&mut c, &start, 0, -9.0, 0.0);
    assert_eq!(c.layout.seat, alone.seat);
    assert!(c.layout.seat.x > 0.0 && c.layout.seat.x < start.seat.x - 1.0);
    assert_eq!(item_step(&start, &c.layout, rug), (0.0, 0.0));

    // A speaker with a locked axis stays on it when another item is dragged, and so does the
    // seat; the dragged item itself moves on both.
    let mut c = selecting(start.clone(), &[RUG]);
    c.selection.toggle_item(0);
    c.selection.toggle_item(1);
    c.axis_locks.insert(1, (false, true));
    c.axis_locks.insert(0, (true, false));
    drag_item(&mut c, &start, rug, 0.20, -0.10);
    assert_eq!(item_step(&start, &c.layout, 1), (0.20, 0.0));
    assert_eq!(item_step(&start, &c.layout, 0), (0.0, -0.10));
    assert_eq!(item_step(&start, &c.layout, rug), (0.20, -0.10));
    c.layout = start.clone();
    drag_item(&mut c, &start, 1, 0.20, -0.10);
    assert_eq!(item_step(&start, &c.layout, 1), (0.20, -0.10));
    assert_eq!(item_step(&start, &c.layout, 0), (0.0, -0.10));

    // The arrow keys follow the same rule.
    let mut c = selecting(start.clone(), &[SOFA_A, RUG]);
    c.selection.toggle_item(0);
    c.selection.toggle_item(1);
    assert!(edit(&mut c, |c| selection_actions::nudge_selection(c, 0.05, -0.05)));
    for i in selected {
        assert_eq!(item_step(&start, &c.layout, i), (0.05, -0.05), "item {i}");
    }
    undo(&mut c);
    assert_eq!(c.layout, start);
}

#[test]
fn a_mirrored_pair_that_is_selected_moves_by_one_step_and_is_not_mirrored_again() {
    let start = group_layout();
    let rug = object_item(&start, RUG);
    assert_eq!(start.mirror_of(0), Some(1));
    let both = |c: &mut Controller| {
        c.mirror_lock = true;
        c.selection.toggle_item(1);
        c.selection.toggle_item(2);
    };
    // Left and Right both selected, Mirror L/R on: whichever item is dragged, each of the two
    // goes by the step of the drag once.
    for dragged in [1, 2, rug] {
        let mut c = selecting(start.clone(), &[RUG]);
        both(&mut c);
        drag_item(&mut c, &start, dragged, 0.20, 0.10);
        for i in [1, 2, rug] {
            assert_eq!(item_step(&start, &c.layout, i), (0.20, 0.10), "item {i}, dragged {dragged}");
        }
    }
    // The arrow keys do the same.
    let mut c = selecting(start.clone(), &[RUG]);
    both(&mut c);
    assert!(selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!((item_step(&start, &c.layout, 1), item_step(&start, &c.layout, 2)), ((0.05, 0.0), (0.05, 0.0)));

    // Only Left selected: Right follows mirrored, as when Left moves alone.
    for dragged in [1, rug] {
        let mut c = selecting(start.clone(), &[RUG]);
        c.mirror_lock = true;
        c.selection.toggle_item(1);
        drag_item(&mut c, &start, dragged, 0.20, 0.10);
        assert_eq!(item_step(&start, &c.layout, 1), (0.20, 0.10), "dragged {dragged}");
        assert_eq!(item_step(&start, &c.layout, 2), (-0.20, 0.10), "dragged {dragged}");
        assert_eq!(item_step(&start, &c.layout, rug), (0.20, 0.10), "dragged {dragged}");
    }
    let mut c = selecting(start.clone(), &[RUG]);
    c.mirror_lock = true;
    c.selection.toggle_item(1);
    assert!(selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!((item_step(&start, &c.layout, 1), item_step(&start, &c.layout, 2)), ((0.05, 0.0), (-0.05, 0.0)));
    // Mirror L/R off: Right is not selected and stays.
    c.layout = start.clone();
    c.mirror_lock = false;
    drag_item(&mut c, &start, rug, 0.20, 0.10);
    assert_eq!((item_step(&start, &c.layout, 1), item_step(&start, &c.layout, 2)), ((0.20, 0.10), (0.0, 0.0)));
}

#[test]
fn a_pinned_seat_or_speaker_stays_when_the_selection_moves() {
    let mut start = group_layout();
    start.seat_pinned = true;
    start.speakers[1].pinned = true;
    let rug = object_item(&start, RUG);
    let selected = |start: &Layout| {
        let mut c = selecting(start.clone(), &[RUG]);
        (0..3).for_each(|i| c.selection.toggle_item(i));
        c
    };
    // The rug dragged: the left speaker goes along, the pinned seat and right speaker stay.
    let mut c = selected(&start);
    drag_item(&mut c, &start, rug, 0.20, 0.10);
    assert_eq!((item_step(&start, &c.layout, rug), item_step(&start, &c.layout, 1)), ((0.20, 0.10), (0.20, 0.10)));
    assert_eq!((c.layout.seat, c.layout.speakers[1].pos), (start.seat, start.speakers[1].pos));
    // The arrow keys leave them as well.
    let mut c = selected(&start);
    assert!(selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!((item_step(&start, &c.layout, rug), item_step(&start, &c.layout, 1)), ((0.05, 0.0), (0.05, 0.0)));
    assert_eq!((c.layout.seat, c.layout.speakers[1].pos), (start.seat, start.speakers[1].pos));
    // The pinned seat dragged itself moves, as when it is the only selected item; the pinned
    // speaker still stays.
    let mut c = selected(&start);
    drag_item(&mut c, &start, 0, 0.20, 0.10);
    assert_eq!((item_step(&start, &c.layout, 0), item_step(&start, &c.layout, rug)), ((0.20, 0.10), (0.20, 0.10)));
    assert_eq!(c.layout.speakers[1].pos, start.speakers[1].pos);
    let mut c = test_controller(start.clone());
    c.selection.select_single(0);
    assert!(selection_actions::nudge_selection(&mut c, 0.05, 0.0));
    assert_eq!(item_step(&start, &c.layout, 0), (0.05, 0.0));
    // The pins themselves are kept.
    assert!(c.layout.seat_pinned && c.layout.speakers[1].pinned);
}

#[test]
fn the_single_cards_are_folded_under_the_group_card_until_asked_for() {
    let mut c = selecting(group_layout(), &[SOFA_A, RUG, LEFT_A]);
    // The Properties panel lists the selection only, as it does when the app starts.
    c.properties_show_all = false;
    let cards = |c: &mut Controller| {
        let mut g = build_group(&c.layout, &c.selection);
        let rows = selection::visible_cards(c, &mut g);
        (rows.iter().map(|r| r.item_index as usize).collect::<Vec<_>>(), g.cards_shown)
    };
    let items = |c: &Controller| c.selection.items().to_vec();

    // A group card: no single cards until the line under it is clicked.
    assert_eq!(cards(&mut c), (vec![], false));
    toggle_group_cards(&mut c);
    assert_eq!(cards(&mut c), (items(&c), true));
    // An edit of the group keeps them listed.
    assert!(edit(&mut c, toggle_disable_selected));
    assert_eq!(cards(&mut c), (items(&c), true));
    toggle_group_cards(&mut c);
    assert_eq!(cards(&mut c), (vec![], false));

    // Another group starts folded, and so does the first one when it is selected again.
    toggle_group_cards(&mut c);
    select(&mut c, &[SOFA_A, RUG]);
    assert_eq!(cards(&mut c), (vec![], false));
    select(&mut c, &[SOFA_A, RUG, LEFT_A]);
    assert_eq!(cards(&mut c), (vec![], false));

    // No group card: the cards as before, one for each selected item.
    toggle_group_cards(&mut c);
    assert!(cards(&mut c).1);
    c.selection.toggle_item(0);
    assert_eq!(cards(&mut c), (items(&c), false));
    c.selection.select_single(object_item(&c.layout, SOFA_A));
    assert_eq!(cards(&mut c), (items(&c), false));
    toggle_group_cards(&mut c);
    assert_eq!(cards(&mut c), (items(&c), false));
    c.selection.clear();
    assert_eq!(cards(&mut c), (vec![], false));

    // "All in room" lists every card whatever is selected.
    select(&mut c, &[SOFA_A, RUG]);
    c.properties_show_all = true;
    assert_eq!(cards(&mut c).0, (0..item_count(&c.layout)).collect::<Vec<_>>());
    c.properties_show_all = false;
    assert_eq!(cards(&mut c), (vec![], false));
}

#[test]
fn a_value_typed_on_the_group_card_goes_only_to_the_objects_it_was_typed_for() {
    let mut c = selecting(group_layout(), &[SOFA_A, SOFA_B]);
    let tag = group(&c).tag;
    assert!(group_is(&c, tag));
    // Another selection before the typed value arrives: it is not theirs.
    select(&mut c, &[SOFA_A, RUG]);
    assert!(!group_is(&c, tag));
    assert_ne!(group(&c).tag, tag);
    select(&mut c, &[SOFA_A, SOFA_B]);
    assert!(group_is(&c, tag));
    c.selection.toggle_item(0);
    assert!(!group_is(&c, tag));

    // No two selections share a tag, also with many objects and in another order.
    let mut lay = group_layout();
    let desk = RoomObject::sized(ObjectKind::Desk, 2.0, 3.0, 0.5, 0.5);
    lay.objects.resize(32, desk);
    let mut c = selecting(lay, &[0, 31]);
    let tag = group(&c).tag;
    for other in [[1, 0], [31, 0], [0, 30]] {
        select(&mut c, &other);
        assert!(!group_is(&c, tag), "{other:?}");
        assert_ne!(group(&c).tag, tag, "{other:?}");
    }
    // Single cards listed for one selection are not listed for another.
    c.properties_show_all = false;
    select(&mut c, &[0, 31]);
    toggle_group_cards(&mut c);
    let mut g = group(&c);
    assert_eq!(selection::visible_cards(&mut c, &mut g).len(), 2);
    select(&mut c, &[1, 0]);
    let mut g = group(&c);
    assert!(selection::visible_cards(&mut c, &mut g).is_empty());
}

#[test]
fn asking_for_one_item_of_a_group_lists_the_single_cards() {
    let mut c = selecting(group_layout(), &[SOFA_A, RUG]);
    c.properties_show_all = false;
    let cards = |c: &mut Controller| {
        let mut g = build_group(&c.layout, &c.selection);
        let rows = selection::visible_cards(c, &mut g);
        (rows.iter().map(|r| r.item_index as usize).collect::<Vec<_>>(), g.cards_shown)
    };
    assert_eq!(cards(&mut c), (vec![], false));
    // A double-click on the sofa, or "Edit properties…" in its menu: its card is listed, the
    // selection and the group card stay.
    let sofa = object_item(&c.layout, SOFA_A);
    let rug = object_item(&c.layout, RUG);
    focus_item(&mut c, sofa);
    assert_eq!((c.selection.items(), c.selection.primary()), (&[sofa, rug][..], Some(sofa)));
    assert_eq!(cards(&mut c), (vec![sofa, rug], true));
    assert_eq!(group(&c).count, 2);
    // An item outside the selection joins it; the cards of the group it makes are listed.
    let panel = object_item(&c.layout, LEFT_A);
    focus_item(&mut c, panel);
    assert_eq!(cards(&mut c), (vec![sofa, rug, panel], true));
    // With no group card nothing changes: the cards are listed as before.
    focus_item(&mut c, 0);
    assert_eq!(cards(&mut c), (vec![sofa, rug, panel, 0], false));
}

/// The planner's file as it was written before there was a group card: the sample room with a
/// wall panel, a soffit trap, a sofa, a rug, a door and a window.
const SAVED_BEFORE: &str = concat!(
    r#"{"layout":{"room":{"width":4.5,"length":6.0,"height":2.6,"ceiling":{"kind":"Flat"},"footprint":{"kind":"Rectangle"},"extra_notches":[null,null,null,null],"bay":null,"extra_bays":[null,null,null,null]},"seat":{"x":2.25,"y":3.7,"z":1.1},"seat_pinned":false,"seat_style":"Seat","speakers":["#,
    r#"{"role":"Left","pos":{"x":1.1,"y":0.9,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"disabled":false,"toe_deg":null,"sub_facing":null},{"role":"Right","pos":{"x":3.4,"y":0.9,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"disabled":false,"toe_deg":null,"sub_facing":null},{"role":"Sub","pos":{"x":0.6,"y":0.5,"z":0.35},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"disabled":false,"toe_deg":null,"sub_facing":null}"#,
    r#"],"area":1,"seat_weights":[1.0,1.0,1.0,1.0,1.0],"crossover_hz":80.0,"auto_crossover":false,"crossover_mode":"Lr24Both","auto_align_subs":true,"sub_use_delay":true,"eq":"CutOnly","bass_shelf_db":4.0,"rt60_s":0.4,"objects":["#,
    r#"{"kind":"Panel10","x":0.0,"y":2.0,"w":0.1,"d":0.6,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}},"#,
    r#"{"kind":"Soffit","x":3.79,"y":5.39,"w":0.42,"d":0.42,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}},"#,
    r#"{"kind":"Sofa","x":1.25,"y":4.1499999999999995,"w":2.0,"d":0.9,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}},"#,
    r#"{"kind":"Rug","x":1.25,"y":2.5,"w":2.0,"d":1.4,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}},"#,
    r#"{"kind":"Door","x":0.0,"y":4.55,"w":0.9,"d":0.9,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}},"#,
    r#"{"kind":"Window","x":2.4,"y":0.05,"w":1.2,"d":0.1,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}}"#,
    r#"],"panels":[]},"map_mode":0,"map_freq":45.0,"mirror_lock":true,"show_reflections":true,"show_ceiling":true,"area_index":1,"eq_index":1,"show_intro":true,"map_modes_version":1,"last_bay":null}"#,
);

#[test]
fn a_room_saved_before_the_group_card_loads_and_saves_unchanged() {
    // The group card keeps nothing in the file: what was written before it is read and written
    // back as it was.
    let mut back: SavedPlanner = serde_json::from_str(SAVED_BEFORE).unwrap();
    back.sanitize();
    assert_eq!(back.layout.objects.len(), 6);
    assert_eq!(
        back.layout.objects[2],
        RoomObject { y: 4.1499999999999995, ..RoomObject::new(ObjectKind::Sofa, 2.25, 4.6) }
    );
    assert_eq!(serde_json::to_string(&back).unwrap(), SAVED_BEFORE);

    // A controller with a group selected and its cards listed saves the same text, and so does
    // one whose group edits were undone.
    let mut c = selecting(back.layout.clone(), &[2, 3]);
    assert_eq!(group(&c).title.as_str(), "2 items");
    toggle_group_cards(&mut c);
    assert!(edit(&mut c, toggle_disable_selected));
    let edited = SavedPlanner { layout: c.layout.clone(), ..back.clone() };
    assert_ne!(serde_json::to_string(&edited).unwrap(), SAVED_BEFORE);
    undo(&mut c);
    let now = SavedPlanner { layout: c.layout.clone(), ..back };
    assert_eq!(serde_json::to_string(&now).unwrap(), SAVED_BEFORE);
}

/// Prints how long the group card takes to build and a group edit takes with 40 objects
/// selected: ceiling panels, wall panels, and furniture.
/// `cargo test -p sph-app group_card_timings_with_many_objects -- --ignored --nocapture`
#[test]
#[ignore]
fn group_card_timings_with_many_objects() {
    let _units = test_units::metric();
    let ms = timing_ms;
    let n = 40;
    let grid = |i: usize| (0.5 + 0.62 * (i % 5) as f64, 0.45 + 0.62 * (i / 5) as f64);
    let ceiling: Vec<RoomObject> = (0..n)
        .map(|i| RoomObject {
            w: 0.6,
            d: 0.6,
            ..RoomObject::ceiling_panel(ObjectKind::Panel5, grid(i).0, grid(i).1, false)
        })
        .collect();
    let wall: Vec<RoomObject> = (0..n)
        .map(|i| {
            let x = if i % 2 == 0 { 0.0 } else { 5.1 };
            RoomObject::sized(ObjectKind::Panel10, x, 0.2 + 0.35 * (i / 2) as f64, 0.10, 0.30)
        })
        .collect();
    let desks: Vec<RoomObject> =
        (0..n).map(|i| RoomObject::sized(ObjectKind::Desk, grid(i).0, grid(i).1, 0.5, 0.5)).collect();
    println!("=== Group card with {n} objects selected (ms) ===");
    println!("objects          build  air gap  panel type  size   height  move");
    for (name, objects) in [("ceiling panels", ceiling), ("wall panels", wall), ("desks", desks)] {
        let mut lay = Layout::preset(RoomDims::new(5.2, 7.4, 2.7), LayoutPreset::Surround51);
        lay.objects = objects;
        lay.add_panel_type("Hard board");
        lay.clamp_into_room();
        let all: Vec<usize> = (0..n).collect();
        let c = selecting(lay.clone(), &all);
        assert_eq!(group(&c).count, n as i32);
        let build_ms = ms(&mut || drop(build_group(&c.layout, &c.selection)), 200);
        // Each edit on a fresh copy of the selection, a value other than the one shown.
        let edit_ms = |f: &dyn Fn(&mut Controller) -> bool, offered: bool| {
            let mut scratch = selecting(lay.clone(), &all);
            let t = ms(
                &mut || {
                    scratch.layout.objects.clone_from(&lay.objects);
                    assert_eq!(f(&mut scratch), offered);
                },
                200,
            );
            if offered {
                format!("{t:.3}")
            } else {
                "-".to_string()
            }
        };
        let g = group(&c);
        let gap = edit_ms(&|c| apply_group_air_gap(c, "3"), g.has_air_gap);
        let kind = edit_ms(&|c| apply_group_panel_type(c, 1), g.has_panel_type);
        let size = edit_ms(&|c| apply_group_size(c, "0.4", "0.4"), g.has_size);
        let height = edit_ms(&|c| apply_group_height(c, "0.5"), g.has_height);
        let dragged = object_item(&lay, n - 1);
        let (px, py) = lay.objects[n - 1].centre();
        let items: Vec<usize> = c.selection.items().to_vec();
        let move_ms = ms(
            &mut || {
                let mut l = lay.clone();
                move_selection(&mut l, &lay, &items, dragged, px + 0.1, py + 0.1, false, &c.axis_locks);
            },
            200,
        );
        println!("{name:<15}  {build_ms:.3}  {gap:>7}  {kind:>10}  {size:>5}  {height:>6}  {move_ms:.3}");
    }
}

#[test]
fn in_imperial_the_cards_show_and_read_inches_and_feet() {
    let _units = test_units::imperial();
    let mut c = selecting(group_layout(), &[CLOUD_A, CLOUD_B]);
    let item = object_item(&c.layout, CLOUD_A);
    let own = |c: &Controller| {
        build_selected_cards(&c.layout, &c.analysis, &c.selection, true, false, &HashMap::new())[item].clone()
    };
    let clouds = |c: &Controller| [c.layout.objects[CLOUD_A], c.layout.objects[CLOUD_B]];
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;

    // Two 10 cm ceiling panels: sold as 4 in, flush under the ceiling, 2 in apart in a grid.
    let g = group(&c);
    assert_eq!((g.thickness_text.as_str(), g.air_gap_text.as_str(), g.grid_spacing_text.as_str()), ("4″", "0″", "2″"));
    assert_eq!((g.width_text.as_str(), g.depth_text.as_str()), ("1′ 11.5″", "3′ 11″"));
    assert_eq!((own(&c).thickness_text.as_str(), own(&c).air_gap_text.as_str()), ("4″", "0″"));

    // A number alone is inches. A thickness of 1 in for both; what is then shown, typed back,
    // is no edit.
    assert!(edit(&mut c, |c| apply_group_thickness(c, "1")));
    assert!(clouds(&c).iter().all(|o| near(o.panel_thickness_m(), 0.0254) && o.kind == ObjectKind::Panel5));
    assert_eq!(group(&c).thickness_text.as_str(), "1″");
    assert!(!edit(&mut c, |c| apply_group_thickness(c, "1″")));
    // The whole inches a panel is sold as give that panel: 4 in is the 10 cm panel, not 10.16 cm.
    assert!(edit(&mut c, |c| apply_group_thickness(c, "4")));
    assert!(clouds(&c).iter().all(|o| o.kind == ObjectKind::Panel10 && o.thickness.is_none()));

    // An air gap of 2 in for both.
    assert!(edit(&mut c, |c| apply_group_air_gap(c, "2")));
    assert!(clouds(&c).iter().all(|o| near(o.air_gap.unwrap(), 0.0508)));
    assert_eq!((group(&c).air_gap_text.as_str(), own(&c).air_gap_text.as_str()), ("2″", "2″"));
    assert!(!edit(&mut c, |c| apply_group_air_gap(c, "2″")));

    // A width of 2 ft for both; the length, typed back as it is shown, stays.
    let length = group(&c).depth_text;
    assert!(edit(&mut c, |c| apply_group_size(c, "2′", &length)));
    assert!(clouds(&c).iter().all(|o| near(o.w, 0.6096) && near(o.d, 1.2)));
    assert_eq!(group(&c).width_text.as_str(), "2′ 0″");

    // Arrange as grid: one row, the panels 2 in apart.
    assert!(edit(&mut c, |c| ceiling_tools::arrange_selected_as_grid(c, "1", "2", true, false).is_ok()));
    let [a, b] = clouds(&c);
    assert!(near(b.x - (a.x + a.w), 0.0508) && near(a.y, b.y), "{a:?} {b:?}");

    // On a panel's own card: a thickness of 1.5 in and an air gap of 3 in.
    assert!(edit(&mut c, |c| ceiling_tools::apply_thickness_for_item(c, item, "1.5")));
    assert!(edit(&mut c, |c| selection_actions::apply_air_gap_for_item(c, item, "3")));
    let o = c.layout.objects[CLOUD_A];
    assert!(near(o.panel_thickness_m(), 0.0381) && near(o.air_gap.unwrap(), 0.0762), "{o:?}");
    assert_eq!((own(&c).thickness_text.as_str(), own(&c).air_gap_text.as_str()), ("1.5″", "3″"));
    assert!(!edit(&mut c, |c| ceiling_tools::apply_thickness_for_item(c, item, "1.5″")));
    assert!(!edit(&mut c, |c| selection_actions::apply_air_gap_for_item(c, item, "3″")));
    // The two panels now differ.
    assert_eq!((group(&c).thickness_text.as_str(), group(&c).air_gap_text.as_str()), (MIXED, MIXED));

    // Wall panels: the air gap on the group card and on a panel's own card.
    select(&mut c, &[LEFT_A, LEFT_B]);
    assert_eq!(group(&c).air_gap_text.as_str(), "0″");
    assert!(edit(&mut c, |c| apply_group_air_gap(c, "1")));
    assert!([LEFT_A, LEFT_B].iter().all(|&k| near(c.layout.objects[k].air_gap.unwrap(), 0.0254)));
    let left = object_item(&c.layout, LEFT_A);
    assert!(edit(&mut c, |c| selection_actions::apply_air_gap_for_item(c, left, "1/2")));
    assert!(near(c.layout.objects[LEFT_A].air_gap.unwrap(), 0.0127));
}
