use super::render::*;
use super::*;
use sph_core::room::RidgeAxis;

#[path = "ceiling_panel_tests.rs"]
mod ceiling_panels;

#[path = "ceiling_tools_tests.rs"]
mod ceiling_tools_tests;

#[path = "feedback_tests.rs"]
mod feedback_tests;

#[path = "floor_covering_tests.rs"]
mod floor_covering;

#[path = "group_tools_tests.rs"]
mod group_tools_tests;

#[path = "panel_face_tests.rs"]
mod panel_faces;

#[test]
fn door_items_and_cards_follow_the_wall_the_door_stands_against() {
    let mut lay = sample_layout();
    // Disabled, on the left wall away from a corner.
    let mut side = RoomObject::new(ObjectKind::Door, 0.45, 2.45);
    side.disabled = true;
    // A 1.6 m double door in the front-left corner.
    let mut corner = RoomObject::new(ObjectKind::Door, 0.45, 0.45);
    corner.w = 1.6;
    corner.double_door = true;
    // In the middle of the room.
    let middle = RoomObject::new(ObjectKind::Door, 2.25, 3.0);
    lay.objects = vec![side, corner, middle];
    let (side_i, corner_i, middle_i) = (object_item(&lay, 0), object_item(&lay, 1), object_item(&lay, 2));
    let items = build_items_with_locks(&lay, &SelectionState::single(side_i), &HashMap::new());
    // Disabled: no doorway, but the leaf is still drawn along the left wall.
    assert!(items[side_i].side_wall && items[side_i].door_wall == -1);
    assert!((items[corner_i].fold_low).abs() < 1e-6 && (items[corner_i].fold_high - 2.9).abs() < 1e-5);
    assert_eq!(items[corner_i].door_wall, 2);
    let a = analyze(&lay);
    let card = |idx| build_selection_card_with_locks(&lay, &a, Some(idx), true, &HashMap::new());
    // Rotate 90 degrees is offered only for the door in a corner.
    assert!(card(corner_i).rotatable && !card(side_i).rotatable && !card(middle_i).rotatable);
    assert!(card(middle_i).detail.contains("Not against a wall"));
    assert!(!card(corner_i).detail.contains("Not against a wall"));
    // A door changes the bass, so the Frequency map is redrawn when one is moved.
    assert!(heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, side_i, &lay));
}

#[test]
fn a_closed_door_is_not_drawn_as_a_furniture_reflection() {
    let mut lay = sample_layout();
    let y = analyze(&lay).reflections.iter().find(|r| r.wall == Wall::Left).expect("a left-wall reflection").y;
    lay.objects = vec![RoomObject::new(ObjectKind::Door, 0.45, y)];
    let a = acoustics::simulate(&lay, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
    let off_door =
        |r: &acoustics::EarlyReflection| matches!(r.surface, Surface::Object { index: 0, .. }) && r.level_db[4] > -10.0;
    assert!(a.speakers.iter().flat_map(|s| &s.reflections).any(off_door), "the 3D model has the reflection");
    let (guides, markers) = build_acoustic_guides(&lay, &a);
    assert!(guides.is_empty() && markers.is_empty(), "{} {}", guides.len(), markers.len());
}

#[test]
fn a_windows_top_field_shows_the_top_of_its_glass_under_a_low_ceiling() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    lay.room = RoomDims::new(4.0, 6.0, 2.0);
    let mut win = RoomObject::new(ObjectKind::Window, 2.0, 5.95);
    win.w = 1.2;
    win.d = 0.1;
    lay.objects = vec![win.clamped(lay.room)];
    let o = lay.objects[0];
    assert!((o.height() - 2.1).abs() < 1e-9);
    // The glass stops 2 cm under the 2.0 m ceiling, and the card shows that.
    assert!((shown_height(lay.room, &o) - 1.98).abs() < 1e-9);
    let card = build_selection_card(&lay, &analyze(&lay), Some(object_item(&lay, 0)));
    assert_eq!(card.height, units::field(1.98));
    // Entering what the field shows changes nothing, and the glass cannot reach the ceiling.
    let parse = |t: &str| selection_actions::parse_item_height(lay.room, &o, t);
    assert_eq!(parse(&units::field(1.98)), None);
    assert_eq!(parse("200cm"), None);
    assert!((parse("150cm").unwrap() - 1.5).abs() < 1e-9);
    // Other items show the height they were given.
    let bed = RoomObject::new(ObjectKind::Bed, 1.0, 3.0);
    assert!((shown_height(lay.room, &bed) - bed.height()).abs() < 1e-9);
    // The glass changes the bass, so the Frequency map is redrawn when a window is moved.
    assert!(heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, object_item(&lay, 0), &lay));
}

#[test]
fn room_texts_give_the_main_rooms_size_with_a_bay() {
    let _units = test_units::metric();
    let plain = RoomDims::new(4.5, 6.0, 2.5);
    assert!(!room_summary(plain).contains("bay"));
    // A 0.6 m back bay: overall 6.6 m long, but the summary gives the main room and the bay.
    let back = bay::apply_bay_toggle(plain, true, None).unwrap();
    let depth = back.bay.unwrap().depth;
    assert!((back.length - 6.0 - depth).abs() < 1e-9);
    let summary = room_summary(back);
    let main = format!("{} × {} × ", units::len(4.5), units::len(6.0));
    assert!(summary.starts_with(&main), "{summary}");
    assert!(summary.ends_with(&format!(" + {} bay", units::len(depth))), "{summary}");
    // An attic ceiling: the flat centre in the pitch tip is the main room's less the slopes.
    let attic = apply_ceiling_edit(back, 3, 0, "2.8").unwrap();
    let Ceiling::DoubleGable { slope_run, .. } = attic.normalized().ceiling else { panic!() };
    let (_, _, w, l) = main_frame(attic.normalized());
    let deck = format!("flat centre {} × {}", units::len(w - 2.0 * slope_run), units::len(l - 2.0 * slope_run));
    let tip = ceiling_descriptions(attic).pitch_tip;
    assert!(tip.contains(&deck), "{tip} / {deck}");
    assert!(ceiling_run_state(attic).2.ends_with(&deck["flat centre ".len()..]));
}

#[test]
fn wall_guides_from_inside_a_bay_stop_at_its_panes() {
    let plain = RoomDims::new(4.5, 6.0, 2.5);
    // The default back bay: 0.6 m deep, centred, so the room is 6.6 m long.
    let back = bay::apply_bay_toggle(plain, true, None).unwrap();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
    // In the bay: sideways each guide ends at a side pane, well short of the main room's walls.
    let [dl, dr, df, _] = wall_reach(back, 2.0, 6.4);
    let pane = |ux, uy| back.ray_hit_wall_2d(2.0, 6.4, ux, uy).unwrap();
    assert!(pane(-1.0, 0.0).1.bay && pane(1.0, 0.0).1.bay);
    assert!(near(dl, pane(-1.0, 0.0).0) && dl < 1.0, "{dl}");
    assert!(near(dr, pane(1.0, 0.0).0) && dr < 2.0, "{dr}");
    // Toward the front, through the opening, to the front wall.
    assert!(near(df, 6.4));
    // In the main room: toward the bay, to the main room's back wall line, not the bay's front.
    let [dl, dr, df, db] = wall_reach(back, 2.25, 3.0);
    assert!(near(dl, 2.25) && near(dr, 2.25) && near(df, 3.0) && near(db, 3.0));
    // A left bay: from inside it, the front guide ends at the front side pane.
    let left = bay::apply_bay_wall(back, SlopeWall::Left).unwrap();
    let x0 = left.main_box()[0];
    assert!(x0 > 0.5);
    let [_, _, df, db] = wall_reach(left, 0.2, 3.0);
    assert!(near(df, left.ray_hit_wall_2d(0.2, 3.0, 0.0, -1.0).unwrap().0) && df < 1.0, "{df}");
    assert!(db < 3.5, "{db}");
    // From the main room, the left guide stops at the opening line.
    assert!(near(wall_reach(left, x0 + 1.0, 3.0)[0], 1.0));
}

#[test]
fn dragging_a_wall_keeps_a_bays_depth_and_sizes_the_main_room() {
    // Without a bay the room simply takes the dragged size.
    let plain = RoomDims::new(4.5, 6.0, 2.5);
    assert_eq!(resized_room(plain, plain, 3.0, 6.0), Some(RoomDims::new(3.0, 6.0, 2.5).normalized()));
    // A 0.6 m bay on the right wall: overall 5.1 m wide.
    let start = bay::apply_bay_wall(bay::apply_bay_toggle(plain, true, None).unwrap(), SlopeWall::Right).unwrap();
    // Dragged in to 3.0 m overall: the main room is 2.4 m, the bay still 0.6 m.
    let narrow = resized_room(start, start, 3.0, 6.0).unwrap();
    assert_eq!(narrow.bay.unwrap().depth, start.bay.unwrap().depth);
    assert!((main_frame(narrow).2 - 2.4).abs() < 1e-9);
    // A size that would leave the main room under 1.5 m is refused, not taken from the bay.
    assert_eq!(resized_room(narrow, start, 1.5, 6.0), None);
    assert_eq!(resized_room(narrow, start, 2.0, 6.0), None);
    // Dragged back out in the same drag, the room is as it began.
    assert_eq!(resized_room(narrow, start, start.width, 6.0), Some(start.normalized()));
    // A back bay keeps its depth when the back wall (or the corner) is dragged.
    let back = bay::apply_bay_toggle(plain, true, None).unwrap();
    let short = resized_room(back, back, 3.0, 4.0).unwrap();
    assert_eq!(short.bay.unwrap().depth, back.bay.unwrap().depth);
    assert_eq!(short.main_box(), [0.0, 0.0, 3.0, 4.0 - back.bay.unwrap().depth]);
    assert_eq!(resized_room(short, back, 3.0, 2.0), None);
}

fn sample_layout() -> Layout {
    Layout {
        room: RoomDims::new(4.5, 6.0, 2.6),
        seat: Point3::new(2.25, 3.7, 1.1),
        seat_pinned: false,
        seat_style: SeatStyle::Seat,
        speakers: vec![
            PlannedSpeaker::new(Role::Left, Point3::new(1.1, 0.9, 1.0)),
            PlannedSpeaker::new(Role::Right, Point3::new(3.4, 0.9, 1.0)),
            PlannedSpeaker::new(Role::Sub, Point3::new(0.6, 0.5, 0.35)),
        ],
        area: 1,
        crossover_hz: 80.0,
        eq: EqPlan::CutOnly,
        bass_shelf_db: 4.0,
        rt60_s: 0.4,
        objects: Vec::new(),
        panels: Vec::new(),
        ..Layout::default()
    }
}

#[test]
fn objects_follow_the_speakers_in_the_item_list_and_stay_in_the_room() {
    let mut layout = sample_layout();
    layout.objects.push(RoomObject::new(ObjectKind::Bed, 1.0, 5.0));
    layout.objects.push(RoomObject::new(ObjectKind::Rug, 2.25, 2.5));
    assert_eq!(item_count(&layout), 6);
    assert_eq!(object_index(&layout, 3), None);
    assert_eq!(object_index(&layout, 4), Some(0));
    assert_eq!(object_index(&layout, 5), Some(1));
    assert_eq!(object_index(&layout, 6), None);
    let items = build_items(&layout, Some(5));
    assert_eq!(items.len(), 6);
    assert_eq!((items[4].kind, items[5].kind), (3, 4));
    assert!(items[5].selected && (items[4].width - 1.6).abs() < 1e-6);

    // Dragged into a corner: its whole rectangle stays inside.
    apply_item_move(&mut layout, 4, -3.0, 99.0, true);
    let bed = layout.objects[0];
    assert!((bed.x, bed.y + bed.d) == (0.0, layout.room.length), "{bed:?}");

    // Its card has edge and size fields and no pin; maps don't depend on where it is except for
    // the best spot.
    let card = build_selection_card(&layout, &analyze(&layout), Some(4));
    assert_eq!(card.title, "Bed");
    assert!(card.removable && !card.pinnable);
    assert_eq!(card.labels[2], "WIDTH");
    assert!(heatmap_depends_on_item(MapKind::Seat, 4, &layout));
    assert!(!heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 4, &layout));
}

#[test]
fn quality_colour_ramp_endpoints_and_midpoint() {
    assert_eq!(quality_color(0.0), QUALITY_LO);
    assert_eq!(quality_color(-1.0), QUALITY_LO);
    assert_eq!(quality_color(0.5), QUALITY_MID);
    assert_eq!(quality_color(1.0), QUALITY_HI);
    assert_eq!(quality_color(2.0), QUALITY_HI);
    let q25 = quality_color(0.25);
    assert!(q25.0 > 235 && q25.1 > 100 && q25.1 < 125);
}

#[test]
fn diverging_colour_zero_is_transparent_and_signs_split() {
    let zero = diverging_pixel(0.0, 0.6, 1.0);
    assert_eq!(zero.a, 0);
    let loud = diverging_pixel(1.0, 0.6, 1.0);
    assert_eq!((loud.r, loud.g, loud.b), FREQ_HI);
    assert!(loud.a > 140);
    let quiet = diverging_pixel(-1.0, 0.6, 1.0);
    assert_eq!((quiet.r, quiet.g, quiet.b), FREQ_LO);
    assert_eq!(quiet.a, loud.a);
    assert_eq!(diverging_pixel(f64::NAN, 0.6, 1.0).a, 0);
}

#[test]
fn bilinear_sampling_handles_finite_nan_and_soft_edges() {
    // 2×2 grid:
    // [ 0.0, 1.0 ]
    // [ NaN, 1.0 ]
    let vals = [0.0, 1.0, f64::NAN, 1.0];
    // Exact centre of cell (0,0) -> 0.0, full coverage.
    let (v, cov) = sample_bilinear(&vals, 2, 2, 0.0, 0.0).unwrap();
    assert!((v - 0.0).abs() < 1e-12);
    assert!((cov - 1.0).abs() < 1e-12);

    // Midpoint of top row -> 0.5, full coverage.
    let (v, cov) = sample_bilinear(&vals, 2, 2, 0.5, 0.0).unwrap();
    assert!((v - 0.5).abs() < 1e-12);
    assert!((cov - 1.0).abs() < 1e-12);

    // Centre of all 4 cells: one NaN has weight 0.25 -> coverage = 0.75,
    // finite weighted average = (0.25*0 + 0.25*1 + 0.25*1) / 0.75 = 2/3.
    let (v, cov) = sample_bilinear(&vals, 2, 2, 0.5, 0.5).unwrap();
    assert!((cov - 0.75).abs() < 1e-12);
    assert!((v - 2.0 / 3.0).abs() < 1e-12);

    // Exact centre of the NaN cell (0,1) -> None (fully transparent).
    assert!(sample_bilinear(&vals, 2, 2, 0.0, 1.0).is_none());

    // Halfway between (0,0) and NaN (0,1) -> value stays 0.0 (no bleed), coverage 0.5.
    let (v, cov) = sample_bilinear(&vals, 2, 2, 0.0, 0.5).unwrap();
    assert!((v - 0.0).abs() < 1e-12);
    assert!((cov - 0.5).abs() < 1e-12);
}

#[test]
fn percentile_stretch_and_quality_render_with_contours() {
    let nx = 20;
    let ny = 20;
    let mut values = vec![0.0; nx * ny];
    for j in 0..ny {
        for i in 0..nx {
            values[j * nx + i] = if j < 2 { f64::NAN } else { 0.4 + 0.5 * (i as f64 / (nx - 1) as f64) };
        }
    }
    let hm = Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best: Some((4.2, 3.0)), current: Some(0.65) };
    let rendered = render_heatmap(&hm, false);
    assert!(rendered.ramp.has_data);
    assert!(rendered.ramp.lo > 0.4 && rendered.ramp.lo < 0.46);
    assert!(rendered.ramp.hi > 0.84 && rendered.ramp.hi < 0.90);
    let w = rendered.buffer.width() as usize;
    let h = rendered.buffer.height() as usize;
    assert!((120..=700).contains(&w) && (120..=700).contains(&h));
    // Top row lies inside the NaN strip -> transparent.
    assert_eq!(rendered.buffer.as_slice()[w / 2].a, 0);
    // Bottom row lies inside valid area -> semi-transparent colour.
    let bottom = rendered.buffer.as_slice()[(h - 1) * w + w / 2];
    assert!(bottom.a > 100 && bottom.a < 210);
}

#[test]
fn wave_field_oscillates_with_half_cycle_sign_flip() {
    let hm = Heatmap {
        kind: MapKind::Frequency { hz: 50.0 },
        nx: 8,
        ny: 8,
        values: vec![6.0; 64],
        phase: Some(vec![0.0; 64]),
        best: None,
        current: None,
    };
    let rendered = render_heatmap(&hm, false);
    let field = rendered.wave.expect("frequency map produces WaveField");
    let f0 = render_wave_frame(&field, 0.0, false);
    let f_half = render_wave_frame(&field, WAVE_CYCLE_S * 0.5, false);
    let p0 = f0.as_slice()[f0.as_slice().len() / 2];
    let ph = f_half.as_slice()[f_half.as_slice().len() / 2];
    assert_eq!((p0.r, p0.g, p0.b), FREQ_HI);
    assert_eq!((ph.r, ph.g, ph.b), FREQ_LO);
    assert!(p0.a > 100 && ph.a > 100);

    // Outgoing travelling wave P(x) = e^{-j k x} (phase = -π/2 at cell 1): at t = T/4 (θ = π/2),
    // cos(phase + θ) = cos(0) = +1 (crest advances outward in +x, not backward into the source).
    let hm_travel = Heatmap {
        kind: MapKind::Frequency { hz: 50.0 },
        nx: 4,
        ny: 4,
        values: vec![6.0; 16],
        phase: Some(vec![-std::f64::consts::FRAC_PI_2; 16]),
        best: None,
        current: None,
    };
    let field_t = render_heatmap(&hm_travel, false).wave.unwrap();
    let f_qtr = render_wave_frame(&field_t, WAVE_CYCLE_S * 0.25, false);
    let pq = f_qtr.as_slice()[f_qtr.as_slice().len() / 2];
    assert_eq!((pq.r, pq.g, pq.b), FREQ_HI);
    assert!(pq.a > 100);
}

#[test]
fn role_picking_follows_canonical_order() {
    let mut sp = Vec::new();
    let expected = [
        Role::Left,
        Role::Right,
        Role::Center,
        Role::SurroundLeft,
        Role::SurroundRight,
        Role::RearLeft,
        Role::RearRight,
        Role::Other,
        Role::Other,
    ];
    for want in expected {
        let picked = pick_next_main_role(&sp);
        assert_eq!(picked, want);
        sp.push(PlannedSpeaker::new(picked, Point3::default()));
    }
}

#[test]
fn seat_faces_the_pair_and_mirror_follows_its_axis() {
    let room = living_room_dims();

    // Corner layout: dragging Left mirrors Right about the corner's diagonal.
    let mut lay = Layout::preset(room, LayoutPreset::Stereo).arrange(Anchor::FrontLeft);
    apply_item_move(&mut lay, 1, 0.3, 2.4, true);
    let (s, l, r) = (lay.seat, lay.speakers[0].pos, lay.speakers[1].pos);
    assert!((r.x - (s.x + (l.y - s.y))).abs() < 1e-9 && (r.y - (s.y + (l.x - s.x))).abs() < 1e-9);
    let items = build_items(&lay, None);
    assert!((items[0].angle + 135.0).abs() < 1e-3, "seat angle {}", items[0].angle);
    let o = orientation_of(&lay);
    assert_eq!(o.anchor, Anchor::FrontLeft);
    assert!(o.label.contains("front-left corner"));
    // Axis runs wall to wall through the seat.
    let on_edge = |x: f32, y: f32| {
        x.abs() < 1e-4
            || y.abs() < 1e-4
            || (x - room.width as f32).abs() < 1e-4
            || (y - room.length as f32).abs() < 1e-4
    };
    assert!(on_edge(o.axis.0, o.axis.1) && on_edge(o.axis.2, o.axis.3));

    // Front-wall layout: drag the pair behind the seat and the seat turns around.
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    let seat_y = lay.seat.y;
    apply_item_move(&mut lay, 2, 3.2, seat_y + 1.5, true);
    assert!((lay.speakers[0].pos.x - (2.0 * lay.seat.x - 3.2)).abs() < 1e-9);
    assert!((lay.speakers[0].pos.y - (seat_y + 1.5)).abs() < 1e-9);
    assert!(build_items(&lay, None)[0].angle.abs() < 1e-3);
    assert_eq!(orientation_of(&lay).anchor, Anchor::BackWall);
}

#[test]
fn angle_convention_matches_contract() {
    // 0 = toward back wall (+y), 90 = right (+x), -90 = left (-x), 180 = front (-y).
    assert!((facing_angle_deg(0.0, 0.0, 0.0, 1.0) - 0.0).abs() < 1e-4);
    assert!((facing_angle_deg(0.0, 0.0, 1.0, 0.0) - 90.0).abs() < 1e-4);
    assert!((facing_angle_deg(0.0, 0.0, -1.0, 0.0) + 90.0).abs() < 1e-4);
    assert!((facing_angle_deg(0.0, 0.0, 0.0, -1.0).abs() - 180.0).abs() < 1e-4);
    // Left speaker at (1, 1) facing seat at (2, 2) -> +45° (down-right).
    assert!((facing_angle_deg(1.0, 1.0, 2.0, 2.0) - 45.0).abs() < 1e-4);
    // Right speaker at (3, 1) facing seat at (2, 2) -> -45° (down-left).
    assert!((facing_angle_deg(3.0, 1.0, 2.0, 2.0) + 45.0).abs() < 1e-4);
}

#[test]
fn speaker_naming_and_sub_colours() {
    let sp = vec![
        PlannedSpeaker::new(Role::Left, Point3::default()),
        PlannedSpeaker::new(Role::Sub, Point3::default()),
        PlannedSpeaker::new(Role::Sub, Point3::default()),
    ];
    assert_eq!(speaker_name(&sp, 0), "Left speaker");
    assert_eq!(speaker_name(&sp, 1), "Subwoofer 1");
    assert_eq!(speaker_name(&sp, 2), "Subwoofer 2");
    assert_ne!(speaker_color(&sp, 1), speaker_color(&sp, 2));
}

#[test]
fn undo_redo_stack_cap_and_branching() {
    let mut s = UndoStack::new(3);
    assert!(!s.can_undo() && !s.can_redo());
    s.push(1);
    s.push(2);
    s.push(3);
    s.push(4); // evicts 1
    assert_eq!(s.undo(5), Some(4));
    assert_eq!(s.undo(4), Some(3));
    assert_eq!(s.undo(3), Some(2));
    assert_eq!(s.undo(2), None);
    assert!(s.can_redo());
    assert_eq!(s.redo(2), Some(3));
    // New edit clears redo stack.
    s.push(3);
    assert!(!s.can_redo());
}

#[test]
fn parse_dims_keeps_untouched_fields_exact_and_layout_files_round_trip() {
    let cur = RoomDims::new(4.4987, 6.0, 2.6);
    let _units = test_units::metric();
    assert_eq!(parse_room_dims("450", " 6.5 m ", "260", cur), Some(RoomDims::new(4.4987, 6.5, 2.6)));
    assert_eq!(parse_room_dims("2.3m", "600", "2.6m", cur), Some(RoomDims::new(2.3, 6.0, 2.6)));
    // Ceiling toggle + sloped/gable edits keep room valid and normalize.
    let sloped = apply_ceiling_edit(cur, 1, SlopeWall::Back.index() as i32, "340").unwrap();
    assert!(!sloped.is_flat() && room_summary(sloped).contains("sloped"));
    let gable = apply_ceiling_edit(sloped, 2, RidgeAxis::FrontToBack.index() as i32, "3.6m").unwrap();
    assert!(matches!(gable.ceiling, Ceiling::Gable { .. }) && room_summary(gable).contains("gable"));
    let flat = apply_ceiling_edit(gable, 0, 0, "").unwrap();
    assert!(flat.is_flat());
    assert_eq!(parse_room_dims("50", "600", "260", cur), None);
    assert_eq!(parse_room_dims("abc", "600", "260", cur), None);

    // A layout survives export → import, pins and cabinet sizes included.
    let mut l = sample_layout();
    l.seat_pinned = true;
    l.speakers[1].pinned = true;
    l.speakers[2].cabinet_m = 0.5;
    let json = serde_json::to_string(&LayoutFile::new(l.clone())).unwrap();
    assert_eq!(LayoutFile::parse(&json).unwrap(), l);
    // The app's own planner.json imports too; junk does not.
    let saved = serde_json::to_string(&SavedPlanner { layout: l.clone(), ..SavedPlanner::default() }).unwrap();
    assert_eq!(LayoutFile::parse(&saved).unwrap().room, l.room);
    assert!(LayoutFile::parse("{}").is_err());
    assert!(LayoutFile::parse("not json").is_err());
}

#[test]
fn rays_show_the_front_and_back_wall_reflections_unless_they_are_turned_off() {
    let lay = sample_layout();
    let a = analyze(&lay);
    let fronts = a.end_reflections.iter().filter(|r| r.wall == Wall::Front).count();
    let backs = a.end_reflections.iter().filter(|r| r.wall == Wall::Back).count();
    let mains = lay.speakers.iter().filter(|s| !s.role.is_sub()).count();
    assert_eq!((fronts, backs), (mains, mains), "{:?}", a.end_reflections);
    let off_the_ends = |show_rays: bool, show_ends: bool| {
        let (_, markers, actions) =
            build_guides_and_markers_with_locks(&lay, &a, None, show_rays, show_ends, None, DistanceLocks::default());
        assert_eq!(markers.len(), actions.len());
        markers.iter().filter(|m| m.label.contains("front wall") || m.label.contains("back wall")).count()
    };
    assert_eq!(off_the_ends(true, true), 2 * mains);
    assert_eq!(off_the_ends(true, false), 0);
    assert_eq!(off_the_ends(false, true), 0);
    // The Rays switch keeps its meaning in older files, and the new one is saved only when off.
    let mut c = test_controller(lay);
    assert!(!serde_json::to_string(&c.saved_state()).unwrap().contains("end_reflections"));
    c.show_end_reflections = false;
    let back: SavedPlanner = serde_json::from_str(&serde_json::to_string(&c.saved_state()).unwrap()).unwrap();
    assert!(back.hide_end_reflections);
}

#[test]
fn facing_a_corner_the_bounces_behind_the_listener_are_front_and_back_reflections() {
    let mut lay = sample_layout();
    lay.speakers.retain(|s| matches!(s.role, Role::Left | Role::Right));
    // Left and Right, aimed with the seat into the front left corner.
    lay.speakers[0].pos = Point3::new(0.6, 1.6, 1.0);
    lay.speakers[1].pos = Point3::new(1.6, 0.6, 1.0);
    lay.seat = Point3::new(2.6, 2.6, lay.seat.z);
    let a = analyze(&lay);
    // More than 0.3 m behind the listener, who faces the corner.
    let behind = |x: &sph_core::planner::Reflection| (2.6 - x.x) + (2.6 - x.y) < -0.3 * 2f64.sqrt();
    assert!(a.end_reflections.iter().any(|x| x.wall == Wall::Back), "{:?}", a.end_reflections);
    assert!(a.end_reflections.iter().all(behind), "{:?}", a.end_reflections);
    assert!(a.reflections.iter().all(|x| !behind(x)), "{:?}", a.reflections);
}

#[test]
fn saved_planner_json_round_trip() {
    let orig = SavedPlanner {
        layout: sample_layout(),
        map_mode: 2,
        map_freq: 63.5,
        mirror_lock: false,
        lr_distance_lock: true,
        head_distance_lock: true,
        show_reflections: true,
        show_ceiling: true,
        hide_end_reflections: false,
        area_index: 2,
        eq_index: 1,
        show_intro: false,
        map_modes_version: 1,
        last_bay: None,
        auto_rules: SpacingRules::default(),
    };
    let json = serde_json::to_string_pretty(&orig).unwrap();
    let back: SavedPlanner = serde_json::from_str(&json).unwrap();
    assert_eq!(back, orig);
}

#[test]
fn near_suggestion_picks_best_within_radius() {
    // 10×10 grid in a 5×5 m room (0.5 m cells).
    let room = RoomDims::new(5.0, 5.0, 2.5);
    let mut values = vec![0.60; 100];
    // Cell (5, 5) centre = (2.75, 2.75) is 0.5 m from (2.25, 2.75), +10 pts better.
    values[5 * 10 + 5] = 0.70;
    // Cell (9, 9) centre = (4.75, 4.75) is far (> 0.8 m), even better, must be ignored.
    values[9 * 10 + 9] = 0.99;
    let hm = Heatmap {
        kind: MapKind::Seat,
        nx: 10,
        ny: 10,
        values,
        phase: None,
        best: Some((4.75, 4.75)),
        current: Some(0.60),
    };
    let (sx, sy, pts) = find_near_suggestion(&hm, room, 2.25, 2.75, |_, _| true).unwrap();
    // A better cell the item can't go to is not suggested.
    assert!(find_near_suggestion(&hm, room, 2.25, 2.75, |x, _| x < 2.5).is_none());
    assert!((sx - 2.75).abs() < 1e-9);
    assert!((sy - 2.75).abs() < 1e-9);
    assert_eq!(pts, 10);
}

#[test]
fn heatmap_dependency_and_effective_map_kind() {
    let l = sample_layout();
    // Seat map: seat drag doesn't invalidate, speaker drag does.
    assert!(!heatmap_depends_on_item(MapKind::Seat, 0, &l));
    assert!(heatmap_depends_on_item(MapKind::Seat, 1, &l));
    // Frequency map: moving seat invalidates when an active sub uses geometric delay / auto-align,
    // and does not invalidate for pure stereo mains (or non-delayed fixed-facing manual sub).
    assert!(heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 0, &l));
    let stereo = Layout::preset(l.room, LayoutPreset::Stereo);
    assert!(!heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 0, &stereo));
    assert!(heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 1, &l));
    // Speaker map for Left (index 0) with mirror=true: dragging Left (1) or Right (2) doesn't
    // invalidate, dragging seat (0) or Sub (3) does.
    let sp_map = MapKind::Speaker { index: 0, mirror: true };
    assert!(heatmap_depends_on_item(sp_map, 0, &l));
    assert!(!heatmap_depends_on_item(sp_map, 1, &l));
    assert!(!heatmap_depends_on_item(sp_map, 2, &l));
    assert!(heatmap_depends_on_item(sp_map, 3, &l));
    // Effective map kind falls back to first non-sub speaker when seat or nothing is selected.
    assert_eq!(effective_map_kind(&l, 1, None, true, 45.0), Some(MapKind::Speaker { index: 0, mirror: true }));
    assert_eq!(effective_map_kind(&l, 1, Some(0), false, 45.0), Some(MapKind::Speaker { index: 0, mirror: false }));
    assert_eq!(effective_map_kind(&l, 1, Some(3), true, 45.0), Some(MapKind::Speaker { index: 2, mirror: true }));
    assert_eq!(effective_map_kind(&l, MAP_OFF, Some(1), true, 45.0), None);
}

#[test]
fn mirror_move_and_seat_move_behaviour() {
    let mut l = sample_layout();
    // Move Left (item 1) with mirror lock on -> Right (item 2) mirrors about seat.x = 2.25.
    apply_item_move(&mut l, 1, 1.25, 1.1, true);
    assert!((l.speakers[0].pos.x - 1.25).abs() < 1e-9);
    assert!((l.speakers[0].pos.y - 1.1).abs() < 1e-9);
    assert!((l.speakers[1].pos.x - 3.25).abs() < 1e-9);
    assert!((l.speakers[1].pos.y - 1.1).abs() < 1e-9);
    // Moving the seat keeps speaker positions unchanged even with mirror lock on.
    let before_l = l.speakers[0].pos;
    let before_r = l.speakers[1].pos;
    apply_item_move(&mut l, 0, 2.6, 3.8, true);
    assert_eq!(l.speakers[0].pos, before_l);
    assert_eq!(l.speakers[1].pos, before_r);
}

#[test]
fn clarity_map_mode_migration_and_rendering() {
    // Files from before the Clarity map: mode 3 was Off.
    let mut old: SavedPlanner = serde_json::from_str(r#"{"map_mode": 3}"#).unwrap();
    old.sanitize();
    assert_eq!(old.map_mode, MAP_OFF);
    let mut new: SavedPlanner = serde_json::from_str(r#"{"map_mode": 3, "map_modes_version": 1}"#).unwrap();
    new.sanitize();
    assert_eq!(new.map_mode, MAP_CLARITY);

    let mut layout = sample_layout();
    assert_eq!(effective_map_kind(&layout, MAP_CLARITY, None, true, 45.0), Some(MapKind::Clarity));
    assert_eq!(effective_map_kind(&layout, MAP_OFF, None, true, 45.0), None);
    assert!(heatmap_depends_on_item(MapKind::Clarity, 0, &layout));
    let hm = heatmap(&layout, MapKind::Clarity, 6.0, &AtomicBool::new(false)).unwrap();
    assert!(hm.best.is_none() && hm.current.is_some_and(f64::is_finite));
    let rendered = render_heatmap(&hm, false);
    assert!(rendered.ramp.has_data);
    assert!(clarity_db(rendered.ramp.lo) < clarity_db(rendered.ramp.hi));
    assert!((clarity_db(clarity_q(2.5)) - 2.5).abs() < 1e-12);
    // Only a subwoofer: nothing to map.
    layout.speakers.retain(|s| s.role.is_sub());
    assert_eq!(effective_map_kind(&layout, MAP_CLARITY, None, true, 45.0), None);
}

#[test]
fn acoustics_card_guides_and_furniture_height() {
    let _units = test_units::metric();
    let mut layout = sample_layout();
    let (s, r) = (layout.speakers[0].pos, layout.seat);
    // A tall cabinet between the first speaker and the seat.
    let mut cab = RoomObject::new(ObjectKind::Cabinet, 0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
    cab.h = 1.8;
    layout.objects.push(cab);
    let a = acoustics::simulate(&layout, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
    let patch = build_acoustics_patch(&layout, &a);
    assert!(!patch.empty);
    assert_eq!(patch.bands.len(), NB);
    assert!(patch.rt_scale >= patch.bands.iter().map(|b| b.rt).fold(0.0, f32::max));
    assert!(patch.echo.starts_with("M "), "{}", &patch.echo[..patch.echo.len().min(40)]);
    assert!(!patch.reflections.is_empty() && patch.reflections.len() <= 5);
    assert!(patch.tips.iter().any(|t| t.kind == 2 && t.text.contains("cabinet")));
    let (guides, markers) = build_acoustic_guides(&layout, &a);
    assert!(guides.iter().any(|g| g.label.contains("blocked by the cabinet")), "a red line for the shadow");
    assert!(markers.iter().all(|m| m.kind == 3));
    assert_eq!(signed_db(-3.6), "−4");
    assert_eq!(signed_db(2.2), "+2");

    // The selection card of furniture carries its height; a rug's doesn't.
    let k = layout.objects.len() - 1;
    let card = build_selection_card(&layout, &analyze(&layout), Some(object_item(&layout, k)));
    assert_eq!(card.height, units::field(1.8));
    assert!(card.detail.contains("open window"));
    layout.objects.push(RoomObject::new(ObjectKind::Rug, 2.25, 2.5));
    let rug = layout.objects.len() - 1;
    assert_eq!(build_selection_card(&layout, &analyze(&layout), Some(object_item(&layout, rug))).height, "");
}

#[test]
fn verdict_scores_and_selection_card() {
    assert_eq!(verdict_text(85.0), "Excellent placement");
    assert_eq!(verdict_text(70.0), "Good placement");
    assert_eq!(verdict_text(55.0), "Could be better");
    assert_eq!(verdict_text(40.0), "Needs work");

    let mut l = sample_layout();
    let a = analyze(&l);
    l.area = 0;
    let rows_single = build_scores(&l, &a);
    assert_eq!(rows_single.len(), 4);
    assert_eq!(rows_single[3].label.as_str(), "Early reflections");
    l.area = 1;
    let rows_multi = build_scores(&l, &a);
    assert_eq!(rows_multi.len(), 5);
    assert_eq!(rows_multi[1].label.as_str(), "Seat-to-seat");
    assert_eq!(rows_multi[4].label.as_str(), "Early reflections");

    let _units = test_units::metric();
    let card = build_selection_card(&l, &a, Some(0));
    assert_eq!(card.title, "Listening seat");
    assert!(!card.removable);
    assert!(card.detail.contains("from the front wall"));
    assert!(card.reference.contains("ears"));
    assert_eq!(card.x, units::field(l.seat.x));
    assert!(card.depth.is_empty());

    let card = build_selection_card(&l, &a, Some(1));
    assert_eq!(card.title, "Left speaker");
    assert!(card.removable);
    assert!(card.detail.contains("to your ears"));
    assert!(card.detail.contains("Back of the cabinet"));
    assert!(card.detail.contains("Boundary dip") && card.detail.contains("floor bounce"));
    assert!(card.reference.contains("front panel"));
    assert_eq!(card.depth, units::field(sph_core::planner::MAIN_DEPTH_M));
}

#[test]
fn atomic_save_to_disk_round_trip() {
    let dir = std::env::temp_dir().join(format!("sph-planner-test-{}", std::process::id()));
    let path = dir.join("planner.json");
    let orig = SavedPlanner {
        layout: sample_layout(),
        map_mode: 1,
        map_freq: 52.0,
        mirror_lock: true,
        lr_distance_lock: false,
        head_distance_lock: true,
        show_reflections: false,
        show_ceiling: false,
        hide_end_reflections: false,
        area_index: 1,
        eq_index: 2,
        show_intro: false,
        map_modes_version: 1,
        last_bay: None,
        auto_rules: SpacingRules::default(),
    };
    orig.save_to(&path).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    let back: SavedPlanner = serde_json::from_str(&raw).unwrap();
    assert_eq!(back, orig);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn end_to_end_engine_analysis_heatmaps_and_wave_speed() {
    let layout = Layout::preset(living_room_dims(), LayoutPreset::StereoSub);
    let a = analyze(&layout);
    assert!(!a.curve.is_empty());
    assert!(!a.modes.is_empty());
    assert!(!curve_path(&a.curve).is_empty());

    let items = build_items(&layout, Some(1));
    assert_eq!(items.len(), 1 + layout.speakers.len());
    assert_eq!(items[0].kind, 0);
    assert_eq!(items[0].angle, 180.0);
    assert!(items[1].selected);
    assert!(items[1].mirrored);

    let cancel = AtomicBool::new(false);
    for kind in [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Frequency { hz: 45.0 }] {
        let hm = heatmap(&layout, kind, 10.0, &cancel).expect("heatmap completes");
        let rendered = render_heatmap(&hm, false);
        assert!(rendered.ramp.has_data);
        let (guides, markers, actions) = build_guides_and_markers(&layout, &a, Some(1), true, Some(&hm));
        assert_eq!(markers.len(), actions.len());
        assert!(!guides.is_empty());
        if let Some(wave) = rendered.wave {
            let t0 = Instant::now();
            let _frame = render_wave_frame(&wave, 0.3, false);
            let dt = t0.elapsed();
            assert!(dt < Duration::from_millis(50), "wave frame took {dt:?}");
        }
    }
}

#[test]
fn ceiling_angle_parsing_contours_and_descriptions() {
    let _units = test_units::metric();
    assert_eq!(parse_angle_deg("13.1"), Some(13.1));
    assert_eq!(parse_angle_deg(" 22,5° "), Some(22.5));
    assert_eq!(parse_angle_deg("30 deg"), Some(30.0));
    assert_eq!(parse_angle_deg("-1"), None);
    assert_eq!(parse_angle_deg("80"), None);
    assert_eq!(parse_angle_deg("nope"), None);

    let flat = RoomDims::new(4.5, 6.0, 2.6);
    assert!(build_ceiling_contours(flat).is_empty());
    assert_eq!(ceiling_low_zone_frac(flat), 0.0);

    // Slanted attic: 1.4 m at Front wall → 3.4 m at Back wall (6 m long).
    let sl = RoomDims::slanted(4.5, 6.0, 1.4, 3.4, SlopeWall::Back);
    assert!((ceiling_low_zone_frac(sl) - 0.3).abs() < 1e-4);
    let contours = build_ceiling_contours(sl);
    assert!(!contours.is_empty());
    assert!(contours.iter().any(|c| c.low_headroom && c.label.contains("headroom")));
    let desc = ceiling_descriptions(sl);
    assert!(desc.measure_hint.contains("Front") && desc.measure_hint.contains("Back"));
    assert!(desc.pitch_tip.contains("grade") && desc.pitch_tip.contains(":12"));

    // Symmetric gable produces pairs of mirrored contours on both sides of the ridge.
    let gb = RoomDims::gable(5.0, 6.0, 1.5, 3.5, RidgeAxis::FrontToBack);
    let gcontours = build_ceiling_contours(gb);
    assert!(gcontours.len() >= 2 && gcontours.len().is_multiple_of(2));
    assert!(gcontours.iter().any(|c| c.low_headroom));

    // Selection card shows overhead ceiling height in non-flat rooms.
    let mut l = sample_layout();
    l.room = sl;
    let a = analyze(&l);
    let seat_card = build_selection_card(&l, &a, Some(0));
    assert!(seat_card.detail.contains("Ceiling above ears:"));
    let sp_card = build_selection_card(&l, &a, Some(1));
    assert!(sp_card.detail.contains("Ceiling above:"));
}

#[test]
fn l_u_shapes_and_attic_ui_helpers_and_persistence() {
    let _units = test_units::metric();
    let base = RoomDims::new(5.0, 6.0, 2.6);

    // Switch Rect -> L-Shape -> U-Shape -> Rect while keeping ceiling intact.
    let attic = apply_ceiling_edit(base, 3, 0, "280").unwrap();
    assert!(matches!(attic.ceiling, Ceiling::DoubleGable { .. }));
    assert!(room_summary(attic).contains("attic"));
    let acontours = build_ceiling_contours(attic);
    assert!(acontours.len() >= 4 && acontours.len().is_multiple_of(4));
    assert!(ceiling_descriptions(attic).measure_hint.contains("4-way gable"));

    let l_attic = apply_shape_edit(attic, 1, CutoutCorner::BackRight.index() as i32, "", "").unwrap();
    assert!(matches!(l_attic.footprint, Footprint::LShape { .. }));
    assert!(matches!(l_attic.ceiling, Ceiling::DoubleGable { .. }));
    assert!(room_summary(l_attic).starts_with("L-shape"));
    assert!(room_summary(l_attic).contains("attic"));

    let l_resized = apply_cutout_resize(l_attic, 1.8, 2.2, 0.0).unwrap();
    let st = shape_ui_state_for(l_resized, SlopeWall::Back);
    assert_eq!(st.0, 1);
    assert!((st.2 - 1.8).abs() < 1e-9);
    assert!((st.3 - 2.2).abs() < 1e-9);

    let u_attic = apply_shape_edit(l_resized, 2, SlopeWall::Back.index() as i32, "", "").unwrap();
    assert!(matches!(u_attic.footprint, Footprint::UShape { .. }));
    assert!(matches!(u_attic.ceiling, Ceiling::DoubleGable { .. }));
    assert!(room_summary(u_attic).starts_with("U-shape"));

    // Dragging an item into the cutout clamps smoothly inside the U-shape.
    let mut lay = Layout::preset(u_attic, LayoutPreset::Stereo);
    apply_item_move(&mut lay, 0, 2.5, 5.6, true);
    assert!(u_attic.contains_xy(lay.seat.x, lay.seat.y));

    // JSON persistence round-trips both L/U footprint and DoubleGable ceiling.
    let saved = SavedPlanner { layout: lay.clone(), ..SavedPlanner::default() };
    let json = serde_json::to_string_pretty(&saved).unwrap();
    let mut back: SavedPlanner = serde_json::from_str(&json).unwrap();
    back.sanitize();
    assert_eq!(back.layout.room, u_attic);
}

#[test]
fn occluded_speaker_shows_blocked_score_detail_and_red_guide() {
    let _units = test_units::metric();
    let u_room = RoomDims::new(3.8, 3.8, 2.5).with_footprint(Footprint::UShape {
        side: SlopeWall::Front,
        notch_width: 1.4,
        notch_depth: 1.4,
        notch_offset: 0.0,
    });
    let mut lay = Layout::preset(u_room, LayoutPreset::Stereo);
    lay.seat = Point3::new(0.45, 1.9, 1.1);
    lay.speakers[0].pos = Point3::new(3.2, 0.25, 1.0);
    lay.speakers[1].pos = Point3::new(3.2, 3.55, 1.0);

    let a = analyze(&lay);
    let rows = build_scores(&lay, &a);
    let img = rows.iter().find(|r| r.label == "Stereo image").unwrap();
    assert_eq!(img.value, 0.0);
    assert!(img.detail.contains("Left blocked by wall"), "got detail: {}", img.detail);

    let (guides, _, _) = build_guides_and_markers(&lay, &a, None, true, None);
    let red = color_rgb(QUALITY_LO);
    assert!(
        guides.iter().any(|g| g.kind == 1 && g.color == red && g.label.contains("blocked")),
        "blocked L leg must be red with blocked label"
    );
    assert!(
        guides.iter().any(|g| g.kind == 1 && g.color != red && !g.label.contains("blocked")),
        "unblocked R leg should not be marked blocked"
    );
}

#[test]
fn ux_expressions_disabled_furniture_locks_and_target_band() {
    let _units = test_units::metric();
    assert!((parse_len("120/2", 1.0, 0.0, 4.5).unwrap() - 0.6).abs() < 1e-12);
    assert!((parse_len("1.2m/2", 1.0, 0.0, 4.5).unwrap() - 0.6).abs() < 1e-12);
    assert!((parse_len("2.3m", 1.0, 0.0, 4.5).unwrap() - 2.3).abs() < 1e-12);
    assert_eq!(units::field(parse_len("2.3m", 1.0, 0.0, 4.5).unwrap()), "230");
    assert!((parse_len("90", 1.0, 0.0, 4.5).unwrap() - 0.9).abs() < 1e-12);
    assert!((parse_len("90cm", 1.0, 0.0, 4.5).unwrap() - 0.9).abs() < 1e-12);
    assert!((parse_len("36in", 1.0, 0.0, 4.5).unwrap() - 36.0 * 0.0254).abs() < 1e-9);
    assert!((parse_angle_deg("45 / 2").unwrap() - 22.5).abs() < 1e-12);

    let mut lay = sample_layout();
    lay.bass_shelf_db = 6.0;
    let mut desk = RoomObject::new(ObjectKind::Desk, 2.25, 2.0);
    desk.disabled = true;
    lay.objects.push(desk);
    let obj_item = object_item(&lay, 0);

    let locks = HashMap::from([(obj_item, (true, false))]);
    let items = build_items_with_locks(&lay, &SelectionState::single(obj_item), &locks);
    assert!(items[obj_item].disabled);
    assert!(items[obj_item].lock_x && !items[obj_item].lock_y);
    assert!(items[obj_item].name.contains("disabled"));

    let a = analyze(&lay);
    let card = build_selection_card_with_locks(&lay, &a, Some(obj_item), true, &locks);
    assert!(card.disableable && card.disabled && card.rotatable);
    assert!(card.lock_x && !card.lock_y);
    assert!(card.can_center_x && card.can_center_y);

    let band = curve_band_path(&a.target_curve, 3.0);
    assert!(band.starts_with("M ") && band.ends_with(" Z"));
    let rows = build_scores(&lay, &a);
    assert!(rows[0].detail.contains("+6 dB"));
}

#[test]
fn head_position_updates_item_name_cards_and_persists() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    lay.seat_style = SeatStyle::Head;
    lay.area = 0;
    lay.objects.push(RoomObject::new(ObjectKind::Desk, lay.seat.x, lay.seat.y));
    let a = analyze(&lay);

    let items = build_items(&lay, Some(0));
    assert_eq!(items[0].name.as_str(), "Head position");

    let seat_card = build_selection_card(&lay, &a, Some(0));
    assert_eq!(seat_card.title, "Head position");
    assert!(seat_card.detail.contains("Single head position"), "got: {}", seat_card.detail);
    assert!(seat_card.reference.contains("desk"), "got: {}", seat_card.reference);

    lay.area = 1;
    let seat_card_3 = build_selection_card(&lay, &a, Some(0));
    assert!(seat_card_3.detail.contains("3 head positions"), "got: {}", seat_card_3.detail);

    let desk_idx = object_item(&lay, 0);
    let desk_card = build_selection_card(&lay, &a, Some(desk_idx));
    assert!(desk_card.detail.contains("Head position can sit over it"), "got: {}", desk_card.detail);

    // Tall desk above ear height reports blocked.
    lay.objects[0].h = 1.25;
    let tall_desk_card = build_selection_card(&lay, &a, Some(desk_idx));
    assert!(tall_desk_card.detail.contains("at or above ear height"), "got: {}", tall_desk_card.detail);

    // Round-trips through LayoutFile and SavedPlanner.
    let file_json = serde_json::to_string(&LayoutFile::new(lay.clone())).unwrap();
    assert_eq!(LayoutFile::parse(&file_json).unwrap().seat_style, SeatStyle::Head);
    let saved = SavedPlanner { layout: lay.clone(), ..SavedPlanner::default() };
    let saved_json = serde_json::to_string(&saved).unwrap();
    let mut back: SavedPlanner = serde_json::from_str(&saved_json).unwrap();
    back.sanitize();
    assert_eq!(back.layout.seat_style, SeatStyle::Head);
}

#[test]
fn sub_card_clearance_sloped_boundary_label_lr_center_and_frequency_seat_dependency() {
    let _units = test_units::metric();
    let room =
        RoomDims::new(4.5, 6.0, 2.6).with_ceiling(Ceiling::Slanted { high_wall: SlopeWall::Back, high_height: 3.4 });
    let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
    let sub_idx = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    lay.speakers[sub_idx].cabinet_m = 0.40;
    lay.speakers[sub_idx].pos = Point3::new(0.8, 0.215, 0.25);
    lay.speakers[sub_idx].sub_facing = Some(Wall::Front);
    let a = analyze(&lay);
    let sub_card = build_selection_card(&lay, &a, Some(1 + sub_idx));
    assert!(
        sub_card.detail.contains("Driver baffle") && sub_card.detail.contains("tight"),
        "expected tight driver clearance warning in sub card: {}",
        sub_card.detail
    );

    lay.speakers[sub_idx].sub_facing = Some(Wall::Back);
    let a_open = analyze(&lay);
    let sub_card_open = build_selection_card(&lay, &a_open, Some(1 + sub_idx));
    assert!(
        sub_card_open.detail.contains("Driver baffle") && !sub_card_open.detail.contains("tight"),
        "open-facing sub should not show tight warning: {}",
        sub_card_open.detail
    );

    // Speaker under a sloped low eave: boundary label must stay "floor" (not "ceiling").
    let mut low_eave = Layout::preset(
        RoomDims::new(4.5, 6.0, 1.5).with_ceiling(Ceiling::Slanted { high_wall: SlopeWall::Back, high_height: 3.2 }),
        LayoutPreset::Stereo,
    );
    low_eave.speakers[0].pos = Point3::new(1.0, 0.5, 1.0);
    let a_sloped = analyze(&low_eave);
    let sp_card = build_selection_card(&low_eave, &a_sloped, Some(1));
    assert!(sp_card.detail.contains("floor ") && !sp_card.detail.contains("ceiling "), "{}", sp_card.detail);

    // Left-wall facing stereo pair with mirror lock: Y is the mirror-collapse axis, X is free to center.
    let lr_lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo).arrange(Anchor::LeftWall);
    let a_lr = analyze(&lr_lay);
    let lr_card = build_selection_card_with_locks(&lr_lay, &a_lr, Some(1), true, &HashMap::new());
    assert!(lr_card.can_center_x && !lr_card.can_center_y, "lr facing mirror center flags wrong");

    // Frequency heatmap depends on seat when an active sub uses geometric delay, not for pure stereo mains.
    let freq = MapKind::Frequency { hz: 60.0 };
    assert!(heatmap_depends_on_item(freq, 0, &lay));
    assert!(!heatmap_depends_on_item(freq, 0, &lr_lay));
}

/// `edit` as one edit of the planner ([`setup::apply_edit`], the layout's part of
/// `commit_edit`): an undo step when it changed the layout.
fn edit(c: &mut Controller, edit: impl FnOnce(&mut Controller) -> bool) -> bool {
    let changed = setup::apply_edit(c, edit);
    let n = item_count(&c.layout);
    c.selection.clamp_to_count(n);
    changed
}

/// How long one run of `f` takes, ms: the mean over `runs` runs after one that is not counted.
/// For the timing tests, which are run by hand (`-- --ignored --nocapture`).
fn timing_ms(f: &mut dyn FnMut(), runs: usize) -> f64 {
    f();
    let t = Instant::now();
    for _ in 0..runs {
        f();
    }
    t.elapsed().as_secs_f64() * 1000.0 / runs as f64
}

/// Take back the last edit; panics when there is none.
fn undo(c: &mut Controller) {
    let current = c.layout.clone();
    c.layout = c.undo.undo(current).expect("an undo step");
}

#[test]
fn build_scores_and_storage_respect_rating_limits() {
    use sph_core::freq_limits::RatingFreqLimits;

    let mut lay = sample_layout();
    lay.area = 1;
    lay.rating_limits = RatingFreqLimits::new(Some(60.0), Some(150.0));
    let a_in = analyze(&lay);
    let rows_in = build_scores(&lay, &a_in);
    let bass = rows_in.iter().find(|r| r.label == "Bass at seat").unwrap();
    assert!(bass.available);
    assert!(bass.tip.contains("60 Hz–150 Hz"), "expected resolved band in tip: {}", bass.tip);

    // Excluding bass & boundary (300 Hz+) marks them unavailable while keeping Stereo image active.
    lay.rating_limits = RatingFreqLimits::new(Some(300.0), None);
    let a_out = analyze(&lay);
    let rows_out = build_scores(&lay, &a_out);
    for name in ["Bass at seat", "Seat-to-seat", "Wall & floor bounce"] {
        let row = rows_out.iter().find(|r| r.label == name).unwrap();
        assert!(!row.available, "{name} should be unavailable at 300 Hz+");
        assert_eq!(row.detail.as_str(), "Outside rating range", "{name} detail mismatch");
    }
    let img = rows_out.iter().find(|r| r.label == "Stereo image").unwrap();
    assert!(img.available);

    // SavedPlanner::sanitize clamps invalid/inverted rating limits safely.
    let mut saved = SavedPlanner { layout: lay, ..SavedPlanner::default() };
    saved.layout.rating_limits = RatingFreqLimits { min_hz: Some(500.0), max_hz: Some(100.0) };
    saved.sanitize();
    assert!(saved.layout.rating_limits.validate().is_ok());
}

/// A controller with no window, for testing the non-UI state transitions.
pub(super) fn test_controller_pub(layout: Layout) -> Controller {
    test_controller(layout)
}

fn test_controller(layout: Layout) -> Controller {
    let analysis = analyze(&layout);
    Controller {
        ui: Weak::default(),
        layout,
        analysis,
        selection: SelectionState::default(),
        axis_locks: HashMap::new(),
        map_mode: MAP_OFF,
        map_freq: 50.0,
        wave_playing: false,
        mirror_lock: false,
        lr_distance_lock: false,
        head_distance_lock: false,
        show_reflections: false,
        show_ceiling: false,
        show_end_reflections: true,
        show_intro: false,
        last_bay: None,
        auto_rules: SpacingRules::default(),
        last_bays: [None; 4],
        active_notch_wall: SlopeWall::Back,
        active_bay_wall: SlopeWall::Back,
        l_ext_mode: false,
        canvas_ppm: 0.0,
        items_model: Rc::new(VecModel::default()),
        cards_model: Rc::new(VecModel::default()),
        properties_show_all: true,
        panel_type_edit: None,
        marker_actions: Vec::new(),
        bass_view_mode: 0,
        current_curve: String::new(),
        ghost_curve: String::new(),
        banner_tip: None,
        pending_confirm: None,
        dragging: None,
        drag_start_layout: None,
        sub_drag_start_layout: None,
        orient_drag_start_layout: None,
        resize_start_layout: None,
        undo: UndoStack::new(MAX_UNDO),
        heatmap_gen: 0,
        heatmap_running: false,
        heatmap_cancel: Arc::new(AtomicBool::new(false)),
        heatmap_pending: None,
        heatmap_asked: None,
        heatmap_for: None,
        cached_heatmap: None,
        cached_ramp: None,
        cached_wave: None,
        cached_is_coarse: false,
        last_drag_map_duration: Duration::ZERO,
        acoustics: None,
        acoustics_for: None,
        ac_running: false,
        ac_cancel: Arc::new(AtomicBool::new(false)),
        ac_pending: None,
        optimizing: false,
        opt_gen: 0,
        opt_cancel: Arc::new(AtomicBool::new(false)),
        modes_pending: false,
        modes_running: false,
        sim_dirty_while_hidden: false,
        move_anim: None,
        move_timer: Timer::default(),
        wave_start: Instant::now(),
        wave_timer: Timer::default(),
        save_timer: Timer::default(),
        save_dirty: false,
        ghost_timer: Timer::default(),
        freq_timer: Timer::default(),
        toast_timer: Timer::default(),
        last_drag_analyze: Instant::now() - Duration::from_secs(1),
        drag_analyze_timer: Timer::default(),
    }
}

#[test]
fn run_analyze_leaves_solving_a_new_room_shape_to_a_worker_thread() {
    let _units = test_units::metric();
    // A box room with a flat ceiling is analysed at once.
    let mut c = test_controller(sample_layout());
    c.layout.seat.x += 0.2;
    c.run_analyze();
    assert!(!c.modes_pending && !c.modes_running);
    assert_eq!(c.analysis, analyze(&c.layout));

    // L-shaped rooms of sizes no other test uses, so their modes are not cached yet.
    let l_room = |cut_width: f64| {
        RoomDims::new(4.5, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackLeft,
            cut_width,
            cut_length: 1.93,
        })
    };
    let before = c.analysis.clone();
    c.layout.room = l_room(1.41);
    c.run_analyze();
    assert!(c.modes_pending && c.modes_running);
    assert_eq!(c.analysis, before, "the last analysis stays until the modes are solved");

    // The worker caches the modes. With no event loop it cannot call back, so wait for the cache.
    let start = Instant::now();
    while !analyze_ready(&c.layout) {
        assert!(start.elapsed() < Duration::from_secs(120), "the worker did not solve the modes");
        std::thread::sleep(Duration::from_millis(10));
    }
    c.run_analyze();
    assert!(!c.modes_pending);
    assert_eq!(c.analysis, analyze(&c.layout));

    // An edit that copies values out of the analysis brings it up to date first.
    c.layout.room = l_room(1.53);
    c.run_analyze();
    assert!(c.modes_pending);
    c.ensure_analysis();
    assert!(!c.modes_pending);
    assert_eq!(c.analysis, analyze(&c.layout));
}

#[path = "panel_and_auto_place_tests.rs"]
mod panel_and_auto_place_tests;

/// The room of [`sample_layout`] with a 10 cm panel on the left wall (object 0), a soffit
/// (object 1) and a desk (object 2).
fn treated_layout() -> Layout {
    let mut lay = sample_layout();
    let panel = RoomObject::sized(ObjectKind::Panel10, 0.0, 2.5, 0.10, 1.20);
    let soffit = lay.new_object(ObjectKind::Soffit);
    lay.objects = vec![panel, soffit, RoomObject::new(ObjectKind::Desk, 2.25, 1.6)];
    lay.clamp_into_room();
    lay
}

#[path = "panel_type_and_gap_tests.rs"]
mod panel_type_and_gap_tests;

#[path = "preset_and_confirm_tests.rs"]
mod preset_and_confirm_tests;

#[test]
fn apply_tilt_mirrors_and_clamps_on_bookshelf_to_tower_switch() {
    use sph_core::planner::{BOOKSHELF_TILT_MAX_DEG, TOWER_TILT_MAX_DEG, TOWER_TILT_MIN_DEG};
    let mut c = test_controller(sample_layout());
    c.mirror_lock = true;

    // Bookshelf mirror lock sets both L and R to +18°.
    assert!(toe_controls::apply_tilt_for_item(&mut c, 1, Some(18.0)));
    assert_eq!(c.layout.speakers[0].tilt_deg, Some(18.0));
    assert_eq!(c.layout.speakers[1].tilt_deg, Some(18.0));

    // Switching L to Tower mirrors R to Tower and clamps both to +10°.
    assert!(selection_actions::apply_kind_for_item(&mut c, 1, true));
    assert_eq!(c.layout.speakers[0].tilt_deg, Some(TOWER_TILT_MAX_DEG));
    assert_eq!(c.layout.speakers[1].tilt_deg, Some(TOWER_TILT_MAX_DEG));

    // Mixed pair (mirror off to switch only R back to bookshelf, then mirror on): each clamps to its own limit.
    c.mirror_lock = false;
    assert!(selection_actions::apply_kind_for_item(&mut c, 2, false));
    c.mirror_lock = true;
    assert!(toe_controls::apply_tilt_for_item(&mut c, 2, Some(-20.0)));
    assert_eq!(c.layout.speakers[1].tilt_deg, Some(-BOOKSHELF_TILT_MAX_DEG));
    assert_eq!(c.layout.speakers[0].tilt_deg, Some(TOWER_TILT_MIN_DEG));

    // Subwoofers reject tilt edits.
    assert!(!toe_controls::apply_tilt_for_item(&mut c, 3, Some(5.0)));
}

#[test]
fn metric_ui_uses_whole_cm_everywhere_and_accepts_explicit_meters() {
    let _units = test_units::metric();
    assert_eq!(units::field_unit(), "cm");

    // Room summary, ceiling contours, and object sizes are whole cm with no `.0` or ` m`.
    let flat = RoomDims::new(4.5, 6.0, 2.6);
    assert_eq!(room_summary(flat), "450 cm × 600 cm × 260 cm");

    let sloped = RoomDims::slanted(4.5, 6.0, 1.4, 3.4, SlopeWall::Back);
    let contours = build_ceiling_contours(sloped);
    assert!(!contours.is_empty());
    for c in &contours {
        let lbl = c.label.as_str();
        if !lbl.is_empty() {
            assert!(lbl.contains("cm"), "expected cm contour label, got {lbl:?}");
            assert!(!lbl.contains('.'), "contour label must not contain decimal point: {lbl:?}");
            assert!(!lbl.contains(" m"), "contour label must not use metres: {lbl:?}");
        }
    }

    for kind in ObjectKind::ALL {
        let sz = object_size_text(kind);
        assert!(sz.contains("cm"), "object_size_text({kind:?}) = {sz:?}");
        assert!(!sz.contains('.'), "object_size_text({kind:?}) must not contain decimal point: {sz:?}");
        assert!(!sz.contains(" m"), "object_size_text({kind:?}) must not use metres: {sz:?}");
    }

    // Typing `2.3m` into room dims and item position fields converts to 2.30 m and formats as "230".
    let resized = parse_room_dims("2.3m", "600", "2.6 m", flat).unwrap();
    assert!((resized.width - 2.3).abs() < 1e-12);
    assert_eq!(units::field(resized.width), "230");
    assert_eq!(room_summary(resized), "230 cm × 600 cm × 260 cm");

    let mut ctrl = test_controller(sample_layout());
    assert!(super::selection_actions::apply_position_for_item(&mut ctrl, 0, "2.3m", "350", "1.1m", ""));
    assert!((ctrl.layout.seat.x - 2.3).abs() < 1e-12);
    assert!((ctrl.layout.seat.y - 3.5).abs() < 1e-12);
    assert!((ctrl.layout.seat.z - 1.1).abs() < 1e-12);
    let seat_card = build_selection_card(&ctrl.layout, &analyze(&ctrl.layout), Some(0));
    assert_eq!(seat_card.x, "230");
    assert_eq!(seat_card.y, "350");
    assert_eq!(seat_card.z, "110");
    assert!(!seat_card.detail.contains(" m"), "{}", seat_card.detail);
    assert!(!seat_card.detail.contains(".0"), "{}", seat_card.detail);
}

#[test]
fn bed_rotation_cycles_4_way_facing_door_height_and_double_click_toggles_work() {
    use sph_core::planner::{Drapes, ObjectKind, RoomObject, WindowSpec};

    let mut lay = sample_layout();
    lay.objects.clear();
    let bed = RoomObject::sized(ObjectKind::Bed, 1.0, 1.0, 1.6, 2.0);
    let door = RoomObject::sized(ObjectKind::Door, 0.0, 0.0, 0.9, 0.9);
    let mut win_bare = RoomObject::sized(ObjectKind::Window, 1.5, 0.0, 1.2, 0.1);
    win_bare.window = WindowSpec { drapes: Drapes::None, drapes_closed: false, ..WindowSpec::DEFAULT };
    let mut win_draped = RoomObject::sized(ObjectKind::Window, 3.0, 0.0, 1.2, 0.1);
    win_draped.window = WindowSpec { drapes: Drapes::Heavy, drapes_closed: false, ..WindowSpec::DEFAULT };
    let tv_console = lay.new_object(ObjectKind::TvConsole);
    lay.objects.extend([bed, door, win_bare, win_draped, tv_console]);
    let tv = lay.new_object(ObjectKind::Tv);
    lay.objects.push(tv);

    let mut ctrl = test_controller(lay);
    let base = 1 + ctrl.layout.speakers.len();
    let (bed_i, door_i, bare_i, draped_i, tv_i) = (base, base + 1, base + 2, base + 3, base + 5);

    // Bed rotates through all 4 facings 0 -> 1 -> 2 -> 3 -> 0 while swapping w/d.
    for expected in [1u8, 2, 3, 0] {
        assert!(super::selection_actions::apply_rotate_for_item(&mut ctrl, bed_i));
        assert_eq!(ctrl.layout.objects[0].facing_steps(), expected);
    }
    assert!((ctrl.layout.objects[0].w - 1.6).abs() < 1e-9);
    assert!((ctrl.layout.objects[0].d - 2.0).abs() < 1e-9);

    // Door has configurable height (default 2.0 m, editable to 2.3 m).
    assert!((shown_height(ctrl.layout.room, &ctrl.layout.objects[1]) - 2.0).abs() < 1e-9);
    assert!(super::selection_actions::apply_height_for_item(&mut ctrl, door_i, "230cm"));
    assert!((ctrl.layout.objects[1].height() - 2.3).abs() < 1e-9);
    assert!((shown_height(ctrl.layout.room, &ctrl.layout.objects[1]) - 2.3).abs() < 1e-9);

    // Double-click toggles: Door opens/closes, draped Window closes/opens drapes, bare Window & Bed fall back to inspector.
    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, door_i), Some(true));
    assert!(ctrl.layout.objects[1].open);
    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, door_i), Some(true));
    assert!(!ctrl.layout.objects[1].open);

    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, bare_i), None);
    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, draped_i), Some(true));
    assert!(ctrl.layout.objects[3].window.drapes_closed);
    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, draped_i), Some(true));
    assert!(!ctrl.layout.objects[3].window.drapes_closed);
    assert_eq!(super::selection_actions::apply_double_click_toggle(&mut ctrl, bed_i), None);

    // TV top & bottom elevation are configurable.
    assert!(super::selection_actions::apply_height_for_item(&mut ctrl, tv_i, "165cm"));
    assert!(super::selection_actions::apply_sill_for_item(&mut ctrl, tv_i, "80cm"));
    let (z0, z1) = ctrl.layout.objects[5].tv_z(ctrl.layout.room);
    assert!((z0 - 0.80).abs() < 1e-9 && (z1 - 1.65).abs() < 1e-9);
}

#[test]
fn the_settings_of_auto_place_are_saved_only_when_changed() {
    let usual = SavedPlanner::default();
    let text = serde_json::to_string(&usual).unwrap();
    assert!(!text.contains("auto_rules"), "{text}");
    let mut c = test_controller(sample_layout());
    c.auto_rules.fill = 1.0;
    let text = serde_json::to_string(&c.saved_state()).unwrap();
    let mut back: SavedPlanner = serde_json::from_str(&text).unwrap();
    back.sanitize();
    assert_eq!(back.auto_rules, c.auto_rules);
    // A file with only one of them has the usual ones for the rest.
    let mut back: SavedPlanner = serde_json::from_str(r#"{"auto_rules": {"side_share": 0.3, "fill": 7}}"#).unwrap();
    back.sanitize();
    assert_eq!(back.auto_rules, SpacingRules { side_share: 0.3, ..SpacingRules::default() });
}
