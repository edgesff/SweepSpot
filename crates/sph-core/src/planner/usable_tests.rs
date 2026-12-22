//! Tests of what makes a room usable for Auto-place.

use super::*;
use crate::room::{CutoutCorner, Footprint};
use spacing::{optimize_spaced, SpacingFound, SpacingRules};

const ALL: OptimizeWhat = OptimizeWhat { seat: true, mains: true, subs: true };
const FREE: KeepDistances = KeepDistances { lr: false, head: false };

fn run(lay: &Layout) -> (Layout, SpacingFound) {
    optimize_spaced(lay, ALL, FREE, Some(SpacingRules::default()), &AtomicBool::new(false)).unwrap()
}

fn put(p: &mut Point3, x: f64, y: f64) {
    (p.x, p.y) = (x, y);
}

/// An L-shaped room with a sofa on the inner wall, a door and a cabinet, facing the front wall.
fn l_room() -> Layout {
    let cut = Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 4.0, cut_length: 6.4 };
    let mut lay = Layout::preset(RoomDims::new(9.5, 10.2, 2.7).with_footprint(cut), LayoutPreset::Stereo);
    put(&mut lay.seat, 6.75, 5.3);
    put(&mut lay.speakers[0].pos, 4.9, 1.75);
    put(&mut lay.speakers[1].pos, 8.6, 1.75);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Sofa, 4.1, 3.7, 0.9, 2.2),
        RoomObject::sized(ObjectKind::Door, 4.0, 2.1, 0.5, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 9.35, 4.2, 0.15, 2.5),
    ];
    lay
}

#[test]
fn a_chair_moved_to_the_back_does_not_turn_the_room() {
    for (x, y) in [(2.0, 9.0), (1.0, 7.5), (4.5, 6.05), (8.8, 9.5), (6.75, 1.0)] {
        let mut lay = l_room();
        put(&mut lay.seat, x, y);
        let (out, how) = run(&lay);
        let (l, r) = (out.speakers[0].pos, out.speakers[1].pos);
        assert_ne!(how, SpacingFound::NoRoom, "({x}, {y})");
        // Facing the front wall: both as far from it, in its third of the room, in the middle.
        assert_eq!(out.anchor(), Anchor::FrontWall, "({x}, {y})");
        assert!((l.y - r.y).abs() < 1e-6 && l.y <= 10.2 / 3.0 + 1e-6 && l.x < r.x, "({x}, {y}): {l:?} {r:?}");
        assert!(((l.x - 4.0) - (9.5 - r.x)).abs() <= 0.31, "({x}, {y}): {l:?} {r:?}");
        let sofa = out.objects[0].gap(out.seat.x, out.seat.y);
        assert!(sofa >= 0.4572 - 1e-6, "({x}, {y}): {sofa} {:?}", out.seat);
    }
}

#[test]
fn a_room_turned_to_a_corner_by_accident_is_set_straight() {
    // As an earlier Auto-place left it: across the corner, but the two sides do not match.
    let mut lay = l_room();
    put(&mut lay.seat, 4.55, 6.02);
    put(&mut lay.speakers[0].pos, 5.46, 2.52);
    put(&mut lay.speakers[1].pos, 8.03, 5.08);
    assert!(lay.anchor().wall().is_none());
    assert_eq!(run(&lay).0.anchor(), Anchor::FrontWall);
}

#[test]
fn a_corner_or_another_wall_that_was_chosen_stays() {
    let lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
    for anchor in Anchor::ALL {
        let (out, how) = run(&lay.arrange(anchor));
        assert_eq!(out.anchor(), anchor);
        assert_ne!(how, SpacingFound::NoRoom, "{anchor:?}");
        // The chair moved aside: it still faces the same way.
        for (x, y) in [(0.5, 0.5), (4.5, 3.0), (2.5, 5.5)] {
            let mut moved = lay.arrange(anchor);
            put(&mut moved.seat, x, y);
            assert_eq!(run(&moved).0.anchor(), anchor, "{anchor:?} ({x}, {y})");
        }
        // Left and Right the other way round stand at the same wall all the same.
        if anchor.wall().is_some() {
            let mut swapped = lay.arrange(anchor);
            let (l, r) = (swapped.speakers[0].pos, swapped.speakers[1].pos);
            (swapped.speakers[0].pos, swapped.speakers[1].pos) = (r, l);
            let (out, how) = run(&swapped);
            assert!(out.anchor() == anchor && how != SpacingFound::NoRoom, "{anchor:?}: {how:?}");
        }
    }
}

#[test]
fn the_seat_is_on_the_sofa_or_clear_of_it_and_off_the_walls() {
    let lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
    let fits = |sofa: Option<RoomObject>, x: f64, y: f64| {
        let mut l = lay.clone();
        l.objects = sofa.into_iter().collect();
        let room = safe_room(l.room);
        // Facing the front wall.
        let usable = Usable::new(&l, room, RoomRules::default(), (0, 1), (true, true));
        put(&mut l.seat, x, y);
        usable.seat_fits(&l, room)
    };
    let sofa = Some(RoomObject::sized(ObjectKind::Sofa, 1.5, 4.0, 2.0, 0.9));
    assert!(fits(sofa, 2.5, 4.45));
    assert!(!fits(sofa, 2.5, 3.9) && !fits(sofa, 1.4, 4.45) && !fits(sofa, 1.55, 4.45));
    assert!(fits(sofa, 2.5, 3.5));
    // Nobody sits along a sofa to look at the speakers.
    assert!(!fits(Some(RoomObject::sized(ObjectKind::Sofa, 2.0, 3.0, 0.9, 2.0)), 2.45, 4.0));
    assert!(fits(None, 2.5, 5.38) && !fits(None, 2.5, 5.5) && !fits(None, 0.5, 4.0));
}

#[test]
fn the_way_from_the_door_to_the_seat_stays_open() {
    // The door is at the front left; a wall of cabinets leaves one way to the back, on the right.
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::StereoSub);
    lay.seat.y = 5.0;
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 0.5, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 0.0, 3.0, 3.6, 0.4),
    ];
    let room = safe_room(lay.room);
    let walk = Walk::new(&lay, room, (0, 1), 0.9144).expect("a door and a way");
    assert!(walk.is_clear(&lay, false));
    let sub = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    put(&mut lay.speakers[sub].pos, 4.3, 3.2);
    assert!(walk.is_clear(&lay, false) && !walk.is_clear(&lay, true));
    let mut blocked = lay.clone();
    put(&mut blocked.speakers[1].pos, 4.3, 3.2);
    assert!(!walk.is_clear(&blocked, false));
    let (out, how) = run(&blocked);
    assert!(how != SpacingFound::NoRoom && walk.is_clear(&out, true), "{how:?} {:?}", out.speakers);
    // Not looked at, no door, or a way that the furniture closes by itself: nothing to keep open.
    assert!(Walk::new(&blocked, room, (0, 1), 0.0).is_none());
    blocked.objects[1] = RoomObject::sized(ObjectKind::Cabinet, 0.0, 2.0, 5.0, 2.5);
    assert!(Walk::new(&blocked, room, (0, 1), 0.9144).is_none());
    lay.objects.remove(0);
    assert!(Walk::new(&lay, room, (0, 1), 0.9144).is_none());
}

#[test]
fn pins_and_locks_go_before_a_usable_room() {
    // A seat pinned off the middle: the speakers still find their place for it.
    let mut lay = l_room();
    lay.seat_pinned = true;
    put(&mut lay.seat, 6.0, 8.8);
    let (out, how) = run(&lay);
    assert_eq!(out.seat, lay.seat);
    assert_ne!(how, SpacingFound::NoRoom);
    // Speakers pinned mid-room: the seat goes in front of them.
    let mut lay = l_room();
    for (i, x) in [(0, 5.5), (1, 8.0)] {
        lay.speakers[i].pinned = true;
        put(&mut lay.speakers[i].pos, x, 5.0);
    }
    put(&mut lay.seat, 2.0, 9.0);
    let (out, how) = run(&lay);
    assert_eq!(out.speakers, lay.speakers);
    let middle = (out.seat.x - 6.75).abs() < 0.5;
    assert!(how != SpacingFound::NoRoom && out.seat.y > 6.0 && middle, "{how:?} {:?}", out.seat);
    // Locked, the pair stays as far apart while it is set straight.
    let mut lay = l_room();
    put(&mut lay.seat, 3.0, 7.0);
    let before = spacing::spacing(&lay).unwrap();
    let keep = KeepDistances { lr: true, head: false };
    let (out, _) = optimize_spaced(&lay, ALL, keep, Some(SpacingRules::default()), &AtomicBool::new(false)).unwrap();
    let after = spacing::spacing(&out).unwrap();
    assert!((after.apart - before.apart).abs() < 0.005, "{after:?}");
    assert_eq!(out.anchor(), Anchor::FrontWall);
}

#[test]
fn a_bay_before_one_speaker_is_a_hole_in_the_wall() {
    let bay = crate::room::Bay { offset: 1.0, ..crate::room::Bay::new(SlopeWall::Front) };
    let lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6).with_bay(Some(bay)), LayoutPreset::Stereo);
    let (out, how) = run(&lay);
    assert!(how == SpacingFound::Set && out.anchor() == Anchor::FrontWall, "{how:?} {:?}", out.speakers);
}

#[test]
fn surrounds_stay_where_they_are_when_only_the_chair_was_moved() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Surround51);
    let find = |l: &Layout, role: Role| l.speakers.iter().position(|s| s.role == role).unwrap();
    let left = find(&lay, Role::SurroundLeft);
    // Where they would be arranged stands a cabinet.
    let at = lay.arrange(Anchor::FrontWall).speakers[left].pos;
    lay.objects = vec![RoomObject::sized(ObjectKind::Cabinet, 0.0, at.y - 0.4, 0.5, 0.8)];
    put(&mut lay.speakers[left].pos, 0.4, 5.6);
    let right = find(&lay, Role::SurroundRight);
    put(&mut lay.speakers[right].pos, 4.6, 5.6);
    put(&mut lay.seat, 0.7, 3.6);
    let (out, how) = run(&lay);
    assert!(how != SpacingFound::NoRoom && out.anchor() == Anchor::FrontWall, "{how:?}");
}

#[test]
fn a_low_table_before_the_sofa_does_not_drive_one_off_it() {
    let mut lay = Layout::preset(RoomDims::new(5.5, 7.0, 2.6), LayoutPreset::Stereo);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 0.3, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Sofa, 1.75, 4.6, 2.0, 0.9),
        RoomObject::sized(ObjectKind::Desk, 2.15, 3.6, 1.2, 0.6),
    ];
    put(&mut lay.seat, 2.75, 4.85);
    let room = safe_room(lay.room);
    let walk = Walk::new(&lay, room, (0, 1), 0.9144).unwrap();
    assert!((walk.half - 0.4572).abs() < 1e-9 && walk.is_clear(&lay, false));
    // A speaker before the door still counts.
    put(&mut lay.speakers[0].pos, 0.8, 0.75);
    assert!(!walk.is_clear(&lay, false));
}

#[test]
fn a_door_that_furniture_closes_does_not_count_and_the_others_do() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::Stereo);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 1.0, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Door, 4.1, 5.5, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 3.0, 4.8, 2.0, 2.2),
    ];
    let walk = Walk::new(&lay, safe_room(lay.room), (0, 1), 0.9144).unwrap();
    assert_eq!(walk.doors.len(), 1);
}

#[test]
fn subwoofers_leave_the_way_from_the_door() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::StereoSub);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 6.0, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 1.4, 4.9, 3.6, 0.3),
    ];
    let sub = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    put(&mut lay.speakers[sub].pos, 0.7, 5.05);
    let room = safe_room(lay.room);
    let walk = Walk::new(&lay, room, (0, 1), 0.9144).unwrap();
    assert!(!walk.is_clear(&lay, true));
    for start in [lay.clone(), lay.arrange(Anchor::FrontRight)] {
        let (out, _) = run(&start);
        assert!(walk.is_clear(&out, true), "{:?} {:?}", out.speakers[sub].pos, out.seat);
    }
    // Pinned, it is furniture.
    lay.speakers[sub].pinned = true;
    assert_ne!(run(&lay).1, SpacingFound::NoRoom);
}

#[test]
fn a_second_run_changes_nothing_also_facing_another_wall() {
    let mut lay = Layout::preset(RoomDims::new(5.07, 6.43, 2.6), LayoutPreset::Stereo);
    lay.objects = vec![RoomObject::sized(ObjectKind::Cabinet, 2.0, 6.0, 1.0, 0.43)];
    for (anchor, door) in [
        (Anchor::BackWall, RoomObject::sized(ObjectKind::Door, 0.0, 1.0, 0.9, 0.9)),
        (Anchor::LeftWall, RoomObject::sized(ObjectKind::Door, 4.17, 1.0, 0.9, 0.9)),
        (Anchor::RightWall, RoomObject::sized(ObjectKind::Door, 0.0, 5.0, 0.9, 0.9)),
    ] {
        let mut lay = lay.arrange(anchor);
        lay.objects.push(door);
        let (once, how) = run(&lay);
        assert_ne!(how, SpacingFound::NoRoom, "{anchor:?}");
        assert_eq!(run(&once).1, SpacingFound::Kept, "{anchor:?}");
    }
}

#[test]
fn a_bay_in_a_side_wall_is_no_more_width() {
    let bay = crate::room::Bay::new(SlopeWall::Left);
    let lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6).with_bay(Some(bay)), LayoutPreset::Stereo);
    let (out, how) = run(&lay);
    let s = spacing::spacing(&out).unwrap();
    assert!(how == SpacingFound::Set && (s.sides.0 - s.sides.1).abs() <= 0.3049, "{how:?} {s:?}");
}

#[test]
fn a_subwoofer_in_a_bed_does_not_hold_everything_back() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::StereoSub);
    lay.objects = vec![RoomObject::sized(ObjectKind::Bed, 3.0, 4.8, 2.0, 2.0)];
    let sub = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    put(&mut lay.speakers[sub].pos, 4.0, 5.8);
    let room = safe_room(lay.room);
    let (out, how) = run(&lay);
    assert!(how == SpacingFound::Set && movable_clear_of_objects(&out, room, ALL), "{how:?} {:?}", out.speakers);
    // Pinned there, it stays there, and the others still find their places.
    lay.speakers[sub].pinned = true;
    let (out, how) = run(&lay);
    assert!(how == SpacingFound::Set && out.speakers[sub] == lay.speakers[sub], "{how:?}");
}

#[test]
fn what_is_pinned_at_the_back_keeps_the_way_it_faces() {
    // The seat pinned at the back, Left and Right not far before it: they go to the front.
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
    lay.seat_pinned = true;
    put(&mut lay.seat, 2.5, 5.3);
    put(&mut lay.speakers[0].pos, 1.75, 3.7);
    put(&mut lay.speakers[1].pos, 3.25, 3.7);
    let (out, how) = run(&lay);
    assert!(how != SpacingFound::NoRoom && out.anchor() == Anchor::FrontWall, "{how:?} {:?}", out.speakers);
    // Left and Right pinned there: the seat stays on its side of them.
    let mut lay = Layout::preset(RoomDims::new(5.0, 10.2, 2.6), LayoutPreset::Stereo);
    put(&mut lay.seat, 2.5, 9.0);
    for (i, x) in [(0, 1.4), (1, 3.6)] {
        lay.speakers[i].pinned = true;
        put(&mut lay.speakers[i].pos, x, 6.2);
    }
    let (out, _) = run(&lay);
    assert!(out.seat.y > 6.2 && out.anchor() == Anchor::FrontWall, "{:?}", out.seat);
}

#[test]
fn a_seat_never_ends_up_outside_the_room() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 2.7, 2.6), LayoutPreset::Stereo);
    for (i, x) in [(0, 1.2), (1, 3.8)] {
        lay.speakers[i].pinned = true;
        put(&mut lay.speakers[i].pos, x, 0.4);
    }
    put(&mut lay.seat, 4.6, 2.1);
    let (out, how) = run(&lay);
    let off = safe_room(out.room).signed_wall_distance_xy(out.seat.x, out.seat.y);
    assert!(off >= 0.29, "{how:?} {:?}", out.seat);
}

#[test]
fn a_subwoofer_dragged_into_the_way_leaves_it_again() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::StereoSub);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 6.0, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 1.4, 5.2, 3.6, 0.3),
    ];
    let (mut placed, _) = run(&lay);
    let sub = placed.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    put(&mut placed.speakers[sub].pos, 0.7, 5.35);
    let walk = Walk::new(&placed, safe_room(placed.room), (0, 1), 0.9144).unwrap();
    assert!(!walk.is_clear(&placed, true));
    let (out, how) = run(&placed);
    assert!(walk.is_clear(&out, true) && how == SpacingFound::Set, "{how:?} {:?}", out.speakers[sub].pos);
}

#[test]
fn a_locked_distance_to_the_seat_is_the_one_that_was_locked() {
    // Left and Right askew, 1.5 m from the seat: straightened, they stand as wide as that allows.
    let mut lay = Layout::preset(RoomDims::new(6.0, 7.0, 2.6), LayoutPreset::Stereo);
    put(&mut lay.seat, 3.0, 4.0);
    put(&mut lay.speakers[0].pos, 1.9, 3.0);
    put(&mut lay.speakers[1].pos, 2.8, 2.5);
    let was = spacing::spacing(&lay).unwrap();
    let keep = KeepDistances { lr: false, head: true };
    let (out, how) = optimize_spaced(&lay, ALL, keep, Some(SpacingRules::default()), &AtomicBool::new(false)).unwrap();
    let s = spacing::spacing(&out).unwrap();
    assert!(
        how == SpacingFound::Set && (s.to_seat - was.to_seat).abs() < 0.01 && s.apart > 1.2,
        "{how:?} {s:?} {was:?}"
    );
}

/// Left, Right and the seat of a 5 x 6 m room set up at its front-right corner.
fn in_a_corner(preset: LayoutPreset) -> Layout {
    let lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), preset).arrange(Anchor::FrontRight);
    run(&lay).0
}

#[test]
fn a_chair_a_little_off_the_line_of_a_corner_goes_back_to_it() {
    for d in [0.1, 0.2, 0.3] {
        let mut lay = in_a_corner(LayoutPreset::Stereo);
        lay.seat.x += d;
        lay.seat.y += d;
        let (out, how) = run(&lay);
        assert_eq!((how, out.anchor()), (SpacingFound::Set, Anchor::FrontRight), "{d}");
        let far = |i: usize| (out.speakers[i].pos.x - out.seat.x).hypot(out.speakers[i].pos.y - out.seat.y);
        assert!((far(0) - far(1)).abs() < 0.02, "{d}: {} {}", far(0), far(1));
    }
}

#[test]
fn a_chair_a_little_off_the_middle_finds_it_where_the_gaps_must_be_the_same() {
    let even = RoomRules { uneven: 0.0, ..RoomRules::default() };
    let rules = SpacingRules { room: Some(even), ..SpacingRules::default() };
    let mut lay = l_room();
    lay.objects.clear();
    for s in &mut lay.speakers {
        s.pos.x -= 0.03;
    }
    lay.seat.x = 6.72;
    let (out, how) = optimize_spaced(&lay, ALL, FREE, Some(rules), &AtomicBool::new(false)).unwrap();
    assert!(how != SpacingFound::NoRoom && (out.seat.x - 6.75).abs() < 0.01, "{how:?} {:?}", out.seat);
}

#[test]
fn one_ratio_for_the_seat_still_gives_the_full_width() {
    let mut lay = Layout::preset(RoomDims::new(4.0, 6.3, 2.6), LayoutPreset::Stereo);
    put(&mut lay.seat, 2.0, 2.94);
    lay.seat_pinned = true;
    let rules = SpacingRules { least_ratio: 1.0, most_ratio: 1.0, fill: 1.0, ..SpacingRules::default() };
    let (out, how) = optimize_spaced(&lay, ALL, FREE, Some(rules), &AtomicBool::new(false)).unwrap();
    let s = spacing::spacing(&out).unwrap();
    assert!(how == SpacingFound::Set && (s.apart - 2.781).abs() < 0.01, "{how:?} {s:?}");
}

#[test]
fn speakers_that_may_stand_far_back_do_not_turn_the_room() {
    let loose = RoomRules { front_share: 1.0, walkway: 0.0, ..RoomRules::default() };
    let rules = SpacingRules { room: Some(loose), ..SpacingRules::default() };
    let mut lay = Layout::preset(RoomDims::new(4.0, 9.0, 2.6), LayoutPreset::Stereo);
    put(&mut lay.seat, 2.0, 8.3);
    for (i, x) in [(0, 0.7), (1, 3.3)] {
        put(&mut lay.speakers[i].pos, x, 5.8);
    }
    assert_eq!(lay.anchor(), Anchor::FrontWall);
    let (out, _) = optimize_spaced(&lay, ALL, FREE, Some(rules), &AtomicBool::new(false)).unwrap();
    assert_eq!(out.anchor(), Anchor::FrontWall);
    // By the usual rules it is the wall behind the listener that they stand near.
    assert_eq!(run(&lay).0.anchor(), Anchor::BackWall);
}

#[test]
fn a_locked_triangle_that_stands_askew_keeps_its_lengths() {
    for (w, l) in [(6.0, 7.0), (4.0, 7.0), (7.5, 8.0)] {
        let mut lay = Layout::preset(RoomDims::new(w, l, 2.6), LayoutPreset::Stereo);
        // 40 degrees to the walls, 4.2 m apart (3.4 m in the narrow room).
        let half = if w < 5.0 { 1.7 } else { 2.1 };
        let (sin, cos) = 40.0_f64.to_radians().sin_cos();
        let mid = (0.5 * w, 0.42 * l);
        put(&mut lay.speakers[0].pos, mid.0 - half * cos, mid.1 + half * sin);
        put(&mut lay.speakers[1].pos, mid.0 + half * cos, mid.1 - half * sin);
        put(&mut lay.seat, mid.0 + 1.9 * sin, mid.1 + 1.9 * cos);
        let was = spacing::spacing(&lay).unwrap();
        for (lr, head) in [(true, true), (true, false), (false, true)] {
            let keep = KeepDistances { lr, head };
            let (out, how) =
                optimize_spaced(&lay, ALL, keep, Some(SpacingRules::default()), &AtomicBool::new(false)).unwrap();
            let s = spacing::spacing(&out).unwrap();
            assert!(!lr || (s.apart - was.apart).abs() < 0.011, "{w} {lr} {head} {how:?}: {was:?} {s:?}");
            assert!(!head || (s.to_seat - was.to_seat).abs() < 0.011, "{w} {lr} {head} {how:?}: {was:?} {s:?}");
        }
    }
}

/// A room with a door at the back, a cabinet that leaves one way past it, and the subwoofer in it.
fn sub_in_the_way() -> Layout {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.6), LayoutPreset::StereoSub);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Door, 0.0, 6.0, 0.9, 0.9),
        RoomObject::sized(ObjectKind::Cabinet, 1.4, 5.2, 3.6, 0.3),
    ];
    let sub = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
    let (mut placed, _) = run(&lay);
    put(&mut placed.speakers[sub].pos, 0.7, 5.35);
    placed
}

#[test]
fn a_subwoofer_in_the_way_leaves_it_with_all_else_pinned_and_it_is_said() {
    let mut lay = sub_in_the_way();
    lay.seat_pinned = true;
    for s in lay.speakers.iter_mut().filter(|s| !s.role.is_sub()) {
        s.pinned = true;
    }
    for panel in [false, true] {
        if panel {
            lay.objects.push(RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6));
        }
        let p = auto_place_keeping(&lay, ALL, true, FREE, Some(SpacingRules::default()), &AtomicBool::new(false));
        let p = p.unwrap();
        assert!(p.way_cleared && p.layout.speakers != lay.speakers, "{panel}");
        let again =
            auto_place_keeping(&p.layout, ALL, true, FREE, Some(SpacingRules::default()), &AtomicBool::new(false));
        assert!(!again.unwrap().way_cleared, "{panel}");
    }
}

#[test]
fn one_ratio_for_the_seat_finds_it_behind_pinned_speakers() {
    let mut lay = Layout::preset(RoomDims::new(4.0, 6.0, 2.6), LayoutPreset::Stereo);
    for (i, x) in [(0, 1.0), (1, 3.0)] {
        put(&mut lay.speakers[i].pos, x, 0.5);
        lay.speakers[i].pinned = true;
    }
    put(&mut lay.seat, 2.0, 2.25);
    let rules = SpacingRules { least_ratio: 1.0, most_ratio: 1.0, ..SpacingRules::default() };
    let (out, how) = optimize_spaced(&lay, ALL, FREE, Some(rules), &AtomicBool::new(false)).unwrap();
    assert!(how == SpacingFound::Set && (out.seat.y - 2.232).abs() < 0.002, "{how:?} {:?}", out.seat);
}

#[test]
fn a_locked_distance_holds_with_the_speakers_at_different_heights() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 7.0, 2.8), LayoutPreset::Stereo);
    put(&mut lay.seat, 2.5, 3.0);
    for (i, x, z) in [(0, 1.65, 1.1), (1, 3.35, 2.4)] {
        put(&mut lay.speakers[i].pos, x, 1.528);
        lay.speakers[i].pos.z = z;
    }
    let mean = |l: &Layout| 0.5 * (l.speakers[0].pos.dist(&l.seat) + l.speakers[1].pos.dist(&l.seat));
    let keep = KeepDistances { lr: false, head: true };
    let (out, how) = optimize_spaced(&lay, ALL, keep, Some(SpacingRules::default()), &AtomicBool::new(false)).unwrap();
    assert!(
        how != SpacingFound::NoRoom && (mean(&out) - mean(&lay)).abs() < 1e-3,
        "{how:?} {} {}",
        mean(&out),
        mean(&lay)
    );
}
