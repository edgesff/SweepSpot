use super::tests::test_controller_pub as test_controller;
use super::*;
use sph_core::planner::ObjectKind;

fn sample_layout() -> Layout {
    Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub)
}

#[test]
fn wall_opening_card_item_and_full_ceiling_height_edit() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    let op = RoomObject::sized(ObjectKind::Opening, 0.0, 2.0, 0.10, 1.2);
    lay.objects.push(op);
    let idx = object_item(&lay, 0);
    let mut c = test_controller(lay);

    let items = build_items_with_locks(&c.layout, &SelectionState::default(), &HashMap::new());
    let it = &items[idx];
    assert_eq!(it.kind, 10);
    assert_eq!(it.door_wall, 0);
    assert!(!it.ceiling);

    // Height can reach the full ceiling (2.60 m = 260 cm) for a pass-through room opening.
    assert!(item_edits::apply_height_for_item(&mut c, idx, "260"));
    assert!((c.layout.objects[0].height() - c.layout.room.height).abs() < 1e-6);

    let a = analyze(&c.layout);
    let cards = build_selected_cards(&c.layout, &a, &SelectionState::single(idx), false, false, &HashMap::new());
    assert!(cards[0].is_opening && !cards[0].openable && !cards[0].is_window);
    assert!(cards[0].detail.contains("pass-through"), "{}", cards[0].detail);
}

#[test]
fn soffit_mounting_height_and_ceiling_corner_mount_switch() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    lay.objects.push(RoomObject { h: 1.2, ..RoomObject::sized(ObjectKind::Soffit, 0.0, 0.0, 0.42, 0.42) });
    let idx = object_item(&lay, 0);
    let mut c = test_controller(lay);
    assert!(speaker_edits::apply_item_name(&mut c, idx, "Rear Left Trap"));

    // Lift vertical soffit trap bottom to 120 cm.
    assert!(item_edits::apply_panel_bottom_for_item(&mut c, idx, "120"));
    assert!((c.layout.objects[0].bottom.unwrap() - 1.2).abs() < 1e-4);

    let a = analyze(&c.layout);
    let cards = build_selected_cards(&c.layout, &a, &SelectionState::single(idx), false, false, &HashMap::new());
    assert!(cards[0].is_soffit && !cards[0].is_ceiling_soffit && cards[0].has_bottom_height);
    assert_eq!(cards[0].panel_bottom_text, "120");
    assert!(cards[0].panel_top_text.contains("240"), "{}", cards[0].panel_top_text);

    // Resizing height keeps bottom edge unless it hits the ceiling.
    assert!(item_edits::apply_height_for_item(&mut c, idx, "150"));
    let (lo, hi) = item_edits::panel_z(c.layout.room, &c.layout.objects[0]);
    assert!((hi - (c.layout.room.height - 0.02)).abs() < 1e-3 && lo > 1.0);

    // Switch vertical soffit trap to ceiling–wall mount while preserving custom name.
    assert!(speaker_edits::apply_soffit_mount(&mut c, idx, 1));
    assert!(c.layout.objects[0].is_ceiling_soffit());
    assert_eq!(c.layout.object_display_name(0), "Rear Left Trap");
    assert_eq!(c.layout.objects[0].bottom, None);

    // Overhead ceiling soffit renders in overhead layer and is skipped by floor hit-testing.
    let items = build_items_with_locks(&c.layout, &SelectionState::default(), &HashMap::new());
    assert!(items[idx].ceiling && items[idx].ceiling_soffit);
    let (cx, cy) = c.layout.objects[0].centre();
    assert_eq!(item_ops::floor_object_under(&c.layout, cx, cy, 0.05), None);

    // Duplicating a ceiling soffit places a clear unnamed copy.
    let src = c.layout.objects[0];
    let added = item_ops::duplicate_objects_in_layout(&mut c.layout, &[src]);
    assert_eq!(added.len(), 1);
    assert_eq!(c.layout.objects[added[0]].name_id, 0);
    assert!(c.layout.objects[added[0]].is_ceiling_soffit());
}

#[test]
fn speaker_dims_axis_mirroring_and_cabinet_bottom_edits() {
    let _units = test_units::metric();
    let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
    let mut c = test_controller(lay.clone());
    c.mirror_lock = true;
    lay.speakers[0].pos.z = 1.0;
    lay.speakers[1].pos.z = 1.0;
    c.layout = lay;

    // External dims (H=45, W=28, D=32 cm) mirror cleanly onto right speaker.
    assert!(speaker_edits::apply_speaker_dims(&mut c, 1, "45", "28", "32"));
    for sp in &c.layout.speakers[..2] {
        assert!((sp.cabinet_height() - 0.45).abs() < 1e-3);
        assert!((sp.width() - 0.28).abs() < 1e-3);
        assert!((sp.depth() - 0.32).abs() < 1e-3);
    }

    // Editing only AXIS X preserves unset AXIS Y (`None`) and mirrors sign (+4 cm L -> -4 cm R).
    assert!(speaker_edits::apply_speaker_axis(&mut c, 1, "4", "32", ""));
    assert!((c.layout.speakers[0].axis_x() - 0.04).abs() < 1e-3);
    assert!((c.layout.speakers[1].axis_x() + 0.04).abs() < 1e-3);
    assert_eq!(c.layout.speakers[0].axis_y_m, None);

    // Setting AXIS Y to 35 cm updates both speakers explicitly.
    assert!(speaker_edits::apply_speaker_axis(&mut c, 1, "4", "35", ""));
    assert!((c.layout.speakers[0].below_driver() - 0.35).abs() < 1e-3);
    assert!((c.layout.speakers[1].below_driver() - 0.35).abs() < 1e-3);

    // Setting cabinet bottom height moves both speakers cleanly.
    assert!(speaker_edits::apply_speaker_bottom(&mut c, 1, "70"));
    assert!((c.layout.speakers[0].cabinet_bottom_z() - 0.70).abs() < 1e-3);
    assert!((c.layout.speakers[1].cabinet_bottom_z() - 0.70).abs() < 1e-3);
    assert!((c.layout.speakers[0].pos.z - 1.05).abs() < 1e-3);

    // "auto" resets optional cabinet dims and axis offsets cleanly.
    assert!(speaker_edits::apply_speaker_axis(&mut c, 1, "auto", "auto", ""));
    assert_eq!(c.layout.speakers[0].axis_x_m, None);
    assert_eq!(c.layout.speakers[0].axis_y_m, None);
    assert!(speaker_edits::apply_speaker_dims(&mut c, 1, "auto", "auto", "32"));
    assert_eq!(c.layout.speakers[0].cabinet_h_m, None);
    assert_eq!(c.layout.speakers[0].cabinet_w_m, None);
}

#[test]
fn custom_names_flow_through_items_cards_sub_panel_captions_and_prune_on_delete() {
    let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
    lay.objects.push(RoomObject::new(ObjectKind::Bookshelf, 0.5, 3.0));
    let mut c = test_controller(lay);

    assert!(speaker_edits::apply_item_name(&mut c, 0, "MLP Chair"));
    assert!(speaker_edits::apply_item_name(&mut c, 1, "Studio L"));
    assert!(speaker_edits::apply_item_name(&mut c, 3, "Corner Sub"));
    let obj_item = object_item(&c.layout, 0);
    assert!(speaker_edits::apply_item_name(&mut c, obj_item, "Vinyl Shelf"));

    let items = build_items_with_locks(&c.layout, &SelectionState::default(), &HashMap::new());
    assert_eq!(items[0].name.as_str(), "MLP Chair");
    assert_eq!(items[1].name.as_str(), "Studio L");
    assert_eq!(items[1].label.as_str(), "Studio L");
    assert_eq!(items[3].name.as_str(), "Corner Sub");
    assert_eq!(items[obj_item].name.as_str(), "Vinyl Shelf");
    assert_eq!(items[obj_item].label.as_str(), "Vinyl Shelf");

    let a = analyze(&c.layout);
    let sub_patch = sub_controls::build_sub_panel(&c.layout, &a, None, |_| false);
    assert_eq!(sub_patch.items[0].label.as_str(), "Corner Sub");
    let caption = map_caption(Some(MapKind::Speaker { index: 0, mirror: false }), &c.layout);
    assert!(caption.contains("Studio L"), "{caption}");

    let cards = build_selected_cards(&c.layout, &a, &SelectionState::single(obj_item), false, false, &HashMap::new());
    assert_eq!(cards[0].title.as_str(), "Vinyl Shelf");
    assert_eq!(cards[0].custom_name.as_str(), "Vinyl Shelf");

    // Removing the named object prunes its orphaned entry from `names`.
    assert_eq!(c.layout.names.len(), 3);
    assert!(selection_actions::remove_items(&mut c, &[obj_item]));
    assert_eq!(c.layout.names.len(), 2);

    // Clearing seat name reverts to default.
    assert!(speaker_edits::apply_item_name(&mut c, 0, "   "));
    assert_eq!(c.layout.seat_display_name(), "Listening seat");
}

#[test]
fn interior_wall_item_card_and_half_wall_edit() {
    let _units = test_units::metric();
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 3.0), LayoutPreset::StereoSub);
    lay.objects.push(RoomObject::sized(ObjectKind::Wall, 1.0, 2.5, 1.5, 0.12));
    let idx = object_item(&lay, 0);
    let mut c = test_controller(lay);

    let items = build_items_with_locks(&c.layout, &SelectionState::default(), &HashMap::new());
    assert_eq!(items[idx].kind, 11);
    assert!(!items[idx].ceiling);

    let a = analyze(&c.layout);
    let cards = build_selected_cards(&c.layout, &a, &SelectionState::single(idx), false, false, &HashMap::new());
    assert_eq!(cards[0].height_text, "300");
    assert!(cards[0].detail.contains("full height"), "{}", cards[0].detail);
    assert!(cards[0].detail.contains("half-wall"), "{}", cards[0].detail);

    // Lowering to 120 cm turns it into a half-wall; raising back to 300 cm resets to dynamic full-height.
    assert!(item_edits::apply_height_for_item(&mut c, idx, "120"));
    assert!((c.layout.objects[0].wall_height(c.layout.room) - 1.2).abs() < 1e-6);
    let a2 = analyze(&c.layout);
    let cards2 = build_selected_cards(&c.layout, &a2, &SelectionState::single(idx), false, false, &HashMap::new());
    assert!(
        cards2[0].detail.contains("half-wall") && !cards2[0].detail.contains("full height"),
        "{}",
        cards2[0].detail
    );
    assert!(item_edits::apply_height_for_item(&mut c, idx, "300"));
    assert_eq!(c.layout.objects[0].h, 0.0);
}
