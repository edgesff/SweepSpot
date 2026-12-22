//! Tests for additive L-shape Wing mode, diagram/canvas labels, and inner-wall distance notes.

use super::*;

const M_PER_FT: f64 = 0.3048;

#[test]
fn l_ext_matches_user_floor_plan_and_round_trips() {
    let _units = test_units::imperial();
    let ft = |v: f64| v * M_PER_FT;

    // Start from the exact user room in subtractive Cutout form:
    // 27' x 23' bounding box, Front-Left cutout 8' x 13'.
    let cutout_room = RoomDims::new(ft(27.0), ft(23.0), ft(8.0)).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: ft(8.0),
        cut_length: ft(13.0),
    });

    let (wing, mw, ml, ew, el) = l_wing_dims(cutout_room).unwrap();
    assert_eq!(wing, CutoutCorner::BackLeft);
    assert!((mw - ft(19.0)).abs() < 1e-9);
    assert!((ml - ft(23.0)).abs() < 1e-9);
    assert!((ew - ft(8.0)).abs() < 1e-9);
    assert!((el - ft(10.0)).abs() < 1e-9);

    // Rebuilding from Wing mode gives the exact same RoomDims with zero extra shift.
    let (rebuilt, shift_dx) = apply_l_ext_edit(cutout_room, wing.index() as i32, "19'", "23'", "8'", "10'").unwrap();
    assert!((rebuilt.width - cutout_room.width).abs() < 1e-4);
    assert!((rebuilt.length - cutout_room.length).abs() < 1e-4);
    assert_eq!(
        rebuilt.footprint,
        Footprint::LShape {
            corner: CutoutCorner::FrontLeft,
            cut_width: match rebuilt.footprint {
                Footprint::LShape { cut_width, .. } => cut_width,
                _ => unreachable!(),
            },
            cut_length: match rebuilt.footprint {
                Footprint::LShape { cut_length, .. } => cut_length,
                _ => unreachable!(),
            },
        }
    );
    assert!(shift_dx.abs() < 1e-4);
}

#[test]
fn flip_front_back_is_an_involution_for_all_corners() {
    for c in CutoutCorner::ALL {
        assert_eq!(flip_front_back(flip_front_back(c)), c);
    }
    assert_eq!(flip_front_back(CutoutCorner::FrontLeft), CutoutCorner::BackLeft);
    assert_eq!(flip_front_back(CutoutCorner::FrontRight), CutoutCorner::BackRight);
}

#[test]
fn l_ext_shifts_contents_for_left_wing_edits_and_enforces_bounds() {
    let _units = test_units::metric();
    let base = RoomDims::new(6.0, 7.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontRight, // BackRight wing (no left cutout)
        cut_width: 2.0,
        cut_length: 4.0,
    });

    // Moving wing from BackRight to BackLeft shifts contents right by ext_w (+2.0 m).
    let (left_wing, dx) =
        apply_l_ext_edit(base, CutoutCorner::BackLeft.index() as i32, "400", "700", "200", "300").unwrap();
    assert!((dx - 2.0).abs() < 1e-9);
    assert_eq!(
        left_wing.footprint,
        Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.0, cut_length: 4.0 }
    );

    // Growing a left wing by +0.5 m shifts contents by +0.5 m.
    let (wider, dx_wider) =
        apply_l_ext_edit(left_wing, CutoutCorner::BackLeft.index() as i32, "400", "700", "250", "300").unwrap();
    assert!((wider.width - 6.5).abs() < 1e-9);
    assert!((dx_wider - 0.5).abs() < 1e-9);

    // Growing Main W while keeping a left wing fixed does not shift contents.
    let (main_wider, dx_main) =
        apply_l_ext_edit(left_wing, CutoutCorner::BackLeft.index() as i32, "500", "700", "200", "300").unwrap();
    assert!((main_wider.width - 7.0).abs() < 1e-9);
    assert!(dx_main.abs() < 1e-9);

    // Exceeding the 15 m UI envelope is rejected cleanly.
    assert!(apply_l_ext_edit(left_wing, CutoutCorner::BackLeft.index() as i32, "1350", "700", "200", "300").is_none());

    // Shrinking Main L while Wing L stays unchanged clamps Wing L cleanly instead of failing.
    let (shorter, _) =
        apply_l_ext_edit(left_wing, CutoutCorner::BackLeft.index() as i32, "400", "320", "200", "300").unwrap();
    assert!((shorter.length - 3.2).abs() < 1e-9);
    let (_, _, _, _, el) = l_wing_dims(shorter).unwrap();
    assert!((el - (3.2 - MIN_CUTOUT_M)).abs() < 1e-9);

    // Typing an explicitly out-of-range Wing L is rejected.
    assert!(apply_l_ext_edit(left_wing, CutoutCorner::BackLeft.index() as i32, "400", "700", "200", "690").is_none());
}

#[test]
fn l_ext_preserves_bay_and_sloped_ceiling() {
    let _units = test_units::metric();
    let base = RoomDims::slanted(7.0, 6.0, 2.4, 3.2, SlopeWall::Back)
        .with_footprint(Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.0, cut_length: 3.0 })
        .with_bay(Some(Bay::new(SlopeWall::Back)));
    let (next, dx) = apply_l_ext_edit(base, CutoutCorner::BackLeft.index() as i32, "520", "600", "200", "300").unwrap();
    assert!(dx.abs() < 1e-9);
    assert!(matches!(next.ceiling, Ceiling::Slanted { .. }));
    assert!(next.bay_on(SlopeWall::Back).is_some());
    assert!((main_frame(next).2 - 7.2).abs() < 1e-9);
}

#[test]
fn hints_and_cutout_labels_describe_outer_span_and_wing() {
    let _units = test_units::metric();
    let r = RoomDims::new(8.2, 7.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: 2.4,
        cut_length: 3.9,
    });
    let cut_hint = shape_hint_for(r, false);
    assert!(cut_hint.contains("Outer span 820 cm × 700 cm"), "{cut_hint}");
    assert!(cut_hint.contains("wing at Back-left"), "{cut_hint}");

    let ext_hint = shape_hint_for(r, true);
    assert!(ext_hint.contains("Main 580 cm × 700 cm + 240 cm × 310 cm wing at Back-left"), "{ext_hint}");
    assert!(ext_hint.contains("outer span 820 cm × 700 cm"), "{ext_hint}");
    assert!(ext_hint.contains("Add → Walls & openings → Wall"), "{ext_hint}");

    let cut = r.cutout_rect().unwrap();
    assert_eq!(cutout_rect_label(r, cut), "Cutout 240 cm × 390 cm");

    let u = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
        side: SlopeWall::Back,
        notch_width: 2.0,
        notch_depth: 1.5,
        notch_offset: 0.0,
    });
    let u_cut = u.cutout_rect().unwrap();
    assert_eq!(cutout_rect_label(u, u_cut), "Notch 200 cm × 150 cm");
}

#[test]
fn inner_wall_note_reports_true_distance_beside_front_left_cutout() {
    let _units = test_units::imperial();
    let ft = |v: f64| v * M_PER_FT;
    let room = RoomDims::new(ft(27.0), ft(23.0), ft(8.0)).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: ft(8.0),
        cut_length: ft(13.0),
    });
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    // Left speaker 54" (4' 6") from the inner left wall, 39" (3' 3") from the front wall.
    lay.speakers[0].pos = Point3::new(ft(8.0 + 4.5), ft(3.25), ft(3.5));
    // Right speaker 54" (4' 6") from the outer right wall.
    lay.speakers[1].pos = Point3::new(ft(27.0 - 4.5), ft(3.25), ft(3.5));
    // Seat 9' from the back wall (14' from front, past the 13' cutout).
    lay.seat = Point3::new(ft(17.5), ft(14.0), ft(3.5));

    let note_l = inner_wall_note(room, lay.speakers[0].pos.x, lay.speakers[0].pos.y).unwrap();
    assert!(note_l.contains("4′ 6″ from inner left wall"), "{note_l}");
    assert!(note_l.contains("cutout extends 8′"), "{note_l}");
    assert!(inner_wall_note(room, lay.speakers[1].pos.x, lay.speakers[1].pos.y).is_none());
    assert!(inner_wall_note(room, lay.seat.x, lay.seat.y).is_none());

    let analysis = analyze(&lay);
    let card = build_selection_card(&lay, &analysis, Some(1));
    assert!(card.detail.contains("4′ 6″ from inner left wall"), "{}", card.detail);
}
