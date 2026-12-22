//! Tests of the panel part of Auto-place.

use super::*;
use crate::room::{Bay, CutoutCorner, Footprint};

const NONE: OptimizeWhat = OptimizeWhat { seat: false, mains: false, subs: false };

fn room() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

fn stereo(room: RoomDims) -> Layout {
    Layout::preset(room, LayoutPreset::Stereo)
}

/// A 10 cm panel on the back wall, where it treats nothing.
fn panel_at_the_back(room: RoomDims, x: f64) -> RoomObject {
    RoomObject::sized(ObjectKind::Panel10, x, room.length - 0.1, 0.6, 0.1)
}

fn place(layout: &Layout) -> Placement {
    auto_place(layout, NONE, true, &AtomicBool::new(false)).expect("not cancelled")
}

fn side_bounces(layout: &Layout) -> Vec<Reflection> {
    let mut bare = layout.clone();
    bare.objects.retain(|o| !o.kind.is_wall_panel());
    analyze(&bare).reflections
}

fn treated(layout: &Layout) -> usize {
    analyze(layout).reflections.iter().filter(|r| r.treated).count()
}

#[test]
fn two_panels_go_to_the_two_strongest_side_wall_reflections() {
    let mut lay = stereo(room());
    lay.objects = vec![panel_at_the_back(lay.room, 0.5), panel_at_the_back(lay.room, 2.0)];
    let found = place(&lay);
    assert_eq!(found.panels_moved, 2);
    assert!(found.reflections_drop_db > 0.5, "{}", found.reflections_drop_db);
    // One on each side wall, over the nearer speaker's bounce.
    let near: Vec<Reflection> = side_bounces(&lay).into_iter().filter(|r| r.delay_ms < 6.0).collect();
    assert_eq!(near.len(), 2);
    for r in near {
        let over = found.layout.objects.iter().any(|o| {
            let on = backing_wall_coord(lay.room, o).map(|(w, _)| w) == Some(r.wall);
            on && r.y >= o.y && r.y <= o.y + o.d
        });
        assert!(over, "{:?} at {:.2}: {:?}", r.wall, r.y, found.layout.objects);
    }
    // Everything but the panels is as it was, and the panels kept all but their place.
    assert_eq!(Layout { objects: lay.objects.clone(), ..found.layout.clone() }, lay);
    for (a, b) in lay.objects.iter().zip(&found.layout.objects) {
        assert!(same_panel(a, b));
        assert!(!b.disabled);
    }
}

#[test]
fn a_second_run_changes_nothing() {
    let mut lay = stereo(room());
    lay.objects = (0..4).map(|i| panel_at_the_back(lay.room, 0.3 + i as f64)).collect();
    let once = place(&lay);
    assert!(once.panels_moved > 0);
    let twice = place(&once.layout);
    assert_eq!(twice.panels_moved, 0, "{:?}\n{:?}", once.layout.objects, twice.layout.objects);
    assert_eq!(twice.layout, once.layout);
}

#[test]
fn a_panel_put_over_a_window_goes_back_and_the_others_stay() {
    let mut lay = stereo(room());
    lay.objects = vec![RoomObject::sized(ObjectKind::Window, 1.4, 5.9, 1.7, 0.1)];
    lay.objects.extend((0..4).map(|i| RoomObject::sized(ObjectKind::Panel10, 1.2 + 0.5 * i as f64, 2.9, 0.1, 0.6)));
    let placed = place(&lay).layout;
    assert_eq!(place(&placed).panels_moved, 0);
    for k in 1..5 {
        for x in [1.4, 1.9, 2.5] {
            let mut moved = placed.clone();
            moved.objects[k] = RoomObject { x, y: 5.9, w: 0.6, d: 0.1, ..placed.objects[k] };
            let found = place(&moved);
            assert_eq!(found.panels_moved, 1, "{k} {x}: {:?}", found.layout.objects);
            let hung = |l: &Layout| {
                let mut rest = l.clone();
                rest.objects[k].disabled = true;
                is_clear(&rest, l.room, &l.objects[k])
            };
            assert!(!hung(&moved) && hung(&found.layout), "{k} {x}: {:?}", found.layout.objects[k]);
            assert_eq!(treated(&found.layout), treated(&placed), "{k} {x}");
        }
    }
}

#[test]
fn panels_on_a_spot_stay_and_the_others_go_the_short_way() {
    let mut lay = stereo(room());
    let at = |x: f64| panel_at_the_back(room(), x);
    lay.objects = [0.0, 1.0, 2.0, 3.0].map(at).to_vec();
    // The first one's place is not a spot any more, a new one is at the far end.
    assert_eq!(share_out(&lay, &[0, 1, 2, 3], &[at(3.9), at(1.0), at(2.0), at(3.0)], &[]), [0, 1, 2, 3]);
    // Nobody is on a spot: no two of them cross.
    assert_eq!(share_out(&lay, &[0, 1, 2, 3], &[at(3.2), at(0.2), at(2.2), at(1.2)], &[]), [3, 0, 2, 1]);
    // With one spot only, the one that has to move takes it, or else the nearest one.
    assert_eq!(share_out(&lay, &[0, 1, 2, 3], &[at(3.2)], &[1]), [1]);
    assert_eq!(share_out(&lay, &[0, 1, 2, 3], &[at(3.2)], &[]), [3]);
}

/// A room with one stretch of open wall, on the left from 2.0 m to 2.7 m.
fn one_open_stretch() -> Layout {
    let mut lay = stereo(room());
    let window = |x: f64, y: f64, w: f64, d: f64| RoomObject::sized(ObjectKind::Window, x, y, w, d);
    lay.objects = vec![
        window(0.0, 0.0, 0.1, 2.0),
        window(0.0, 2.7, 0.1, 3.3),
        window(4.4, 0.0, 0.1, 6.0),
        window(0.0, 0.0, 4.5, 0.1),
        window(0.0, 5.9, 4.5, 0.1),
    ];
    lay
}

#[test]
fn a_panel_that_cannot_go_anywhere_keeps_the_others_out_of_its_place() {
    // The second panel sticks out of the open stretch into a cabinet; there is room for one.
    let mut lay = one_open_stretch();
    lay.objects.extend([
        RoomObject::sized(ObjectKind::Panel10, 1.5, 3.5, 0.1, 0.6),
        RoomObject::sized(ObjectKind::Panel10, 0.05, 2.3, 0.6, 0.1),
        RoomObject::sized(ObjectKind::Cabinet, 0.6, 2.0, 0.4, 0.7),
    ]);
    let found = place(&lay).layout;
    let (a, b) = (found.objects[5], found.objects[6]);
    let apart =
        a.x + a.w <= b.x + 1e-6 || b.x + b.w <= a.x + 1e-6 || a.y + a.d <= b.y + 1e-6 || b.y + b.d <= a.y + 1e-6;
    assert!(apart, "{a:?}\n{b:?}");
}

#[test]
fn only_a_window_or_a_door_makes_a_panel_leave_its_wall() {
    let lay = stereo(room());
    let panel = RoomObject { h: 1.2, ..RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6) };
    let over = |kind: ObjectKind, y: f64, w: f64| {
        let mut plan = lay.clone();
        plan.objects = vec![RoomObject::sized(kind, 0.0, y, w, 1.0)];
        over_opening(&plan, lay.room, &panel)
    };
    assert!(over(ObjectKind::Window, 1.8, 0.1) && over(ObjectKind::Door, 1.8, 1.0));
    // Beside them it hangs well.
    assert!(!over(ObjectKind::Window, 2.6, 0.1) && !over(ObjectKind::Door, 1.0, 1.0));
    // A sofa in front of it covers only its lower part.
    assert!(!over(ObjectKind::Sofa, 1.8, 0.9));
    // Standing in the room it hangs on no wall.
    assert!(over_opening(&lay, lay.room, &RoomObject { x: 1.5, ..panel }));
}

#[test]
fn a_panel_whose_place_is_taken_goes_to_one_nearby() {
    // Two panels on the same place, as after a copy: one stays, the other goes beside it.
    let mut lay = stereo(room());
    let window = |x: f64, y: f64, w: f64, d: f64| RoomObject::sized(ObjectKind::Window, x, y, w, d);
    lay.objects = vec![window(0.0, 0.0, 0.1, 6.0), window(4.4, 0.0, 0.1, 6.0), window(0.0, 0.0, 4.5, 0.1)];
    lay.objects.push(panel_at_the_back(lay.room, 3.2));
    lay = place(&lay).layout;
    lay.objects.push(lay.objects[3]);
    let found = place(&lay);
    assert_eq!(found.panels_moved, 1);
    let score = |l: &Layout| quick_score(l, l.room);
    let (a, b) = (found.layout.objects[3], found.layout.objects[4]);
    let (stays, goes) = if same_place(&a, &lay.objects[3]) { (a, 4) } else { (b, 3) };
    assert!(same_place(&stays, &lay.objects[3]));
    // No spot that is nearer is as good.
    let mut rest = found.layout.clone();
    rest.objects[goes].disabled = true;
    let went = found.layout.objects[goes];
    let best =
        spare_spots(&rest, lay.room, &went).into_iter().map(|o| score(&with(&rest, goes, o))).fold(0.0, f64::max);
    for o in spare_spots(&rest, lay.room, &RoomObject { disabled: false, ..went }) {
        if centres_apart(&o, &stays) < centres_apart(&went, &stays) - 1e-6 {
            assert!(score(&with(&rest, goes, o)) < best - MIN_POINTS + 1e-6, "{o:?} {went:?}");
        }
    }
}

#[test]
fn pinned_and_disabled_panels_and_traps_stay() {
    let mut lay = stereo(room());
    let pinned = RoomObject { pinned: true, ..panel_at_the_back(lay.room, 0.5) };
    let disabled = RoomObject { disabled: true, ..panel_at_the_back(lay.room, 1.5) };
    let free = RoomObject { pinned: true, ..RoomObject::sized(ObjectKind::Panel10, 1.0, 3.0, 0.1, 0.6) };
    let trap = RoomObject::new(ObjectKind::Soffit, 0.21, 5.79);
    lay.objects = vec![pinned, disabled, free, trap];
    assert!(!anything_to_place(&lay, NONE, true));
    assert_eq!(place(&lay).layout, lay);
    lay.objects.push(panel_at_the_back(lay.room, 2.5));
    assert!(anything_to_place(&lay, NONE, true));
    assert!(!anything_to_place(&lay, NONE, false));
    let found = place(&lay);
    assert_eq!(found.panels_moved, 1);
    assert_eq!(found.layout.objects[..4], lay.objects[..4]);
}

#[test]
fn panels_standing_in_the_room_go_on_the_walls() {
    let mut lay = stereo(room());
    lay.objects = (0..4).map(|i| RoomObject::sized(ObjectKind::Panel10, 1.2 + 0.5 * i as f64, 2.9, 0.1, 0.6)).collect();
    assert!(lay.objects.iter().all(|o| panel_off_the_wall(lay.room, o)));
    assert!(anything_to_place(&lay, NONE, true));
    let found = place(&lay);
    assert_eq!(found.panels_moved, 4);
    assert!(treated(&found.layout) >= 2, "{:?}", found.layout.objects);
    for (k, o) in found.layout.objects.iter().enumerate() {
        assert!(is_clear(&without(&found.layout, k), lay.room, o), "{o:?}");
    }
    assert_eq!(place(&found.layout).panels_moved, 0);
    // One that already does its work stays; the others leave it its place.
    let mut mixed = found.layout.clone();
    mixed.objects[3] = lay.objects[3];
    let again = place(&mixed);
    assert_eq!(again.panels_moved, 1);
    assert_eq!(again.layout.objects[..3], mixed.objects[..3]);
}

#[test]
fn a_panel_standing_in_the_room_stays_if_no_wall_has_room_for_it() {
    let mut lay = stereo(room());
    let window = |x: f64, y: f64, w: f64, d: f64| RoomObject::sized(ObjectKind::Window, x, y, w, d);
    // 0.7 m of the left wall is open: enough for one of the two.
    lay.objects = vec![
        window(0.0, 0.0, 0.1, 2.0),
        window(0.0, 2.7, 0.1, 3.3),
        window(4.4, 0.0, 0.1, 6.0),
        window(0.0, 0.0, 4.5, 0.1),
        window(0.0, 5.9, 4.5, 0.1),
        RoomObject::sized(ObjectKind::Panel10, 1.5, 2.6, 0.1, 0.6),
        RoomObject::sized(ObjectKind::Panel10, 3.0, 2.6, 0.1, 0.6),
    ];
    let found = place(&lay);
    assert_eq!(found.panels_moved, 1, "{:?}", found.layout.objects);
    assert_eq!(found.layout.objects.iter().filter(|o| panel_off_the_wall(lay.room, o)).count(), 1);
}

#[test]
fn without_a_main_speaker_there_is_nothing_to_treat() {
    let mut lay = stereo(room());
    lay.objects = vec![panel_at_the_back(lay.room, 0.5)];
    for s in &mut lay.speakers {
        s.disabled = true;
    }
    assert!(!anything_to_place(&lay, NONE, true));
    assert_eq!(place(&lay).layout, lay);
}

#[test]
fn ceiling_panels_stay_on_the_ceiling_and_wall_panels_on_walls() {
    let mut lay = stereo(room());
    lay.objects =
        vec![RoomObject::ceiling_panel(ObjectKind::Panel10, 1.0, 5.0, true), panel_at_the_back(lay.room, 0.5)];
    let found = place(&lay);
    assert!(found.layout.objects[0].is_ceiling_panel());
    assert!(backing_wall_coord(lay.room, &found.layout.objects[1]).is_some());
    assert!(
        analyze(&found.layout).ceiling_reflections.iter().any(|r| r.covered),
        "over a ceiling reflection: {:?}",
        found.layout.objects[0]
    );
    assert!(same_size(&found.layout.objects[0], &lay.objects[0]));
}

#[test]
fn a_panel_keeps_off_windows_doors_and_tall_furniture_but_hangs_above_a_sofa() {
    let base = stereo(room());
    let bounce = side_bounces(&base).into_iter().find(|r| r.speaker == 0 && r.wall == Wall::Left).unwrap().y;
    let in_the_way = |kind: ObjectKind, w: f64| {
        let mut lay = base.clone();
        lay.objects = vec![RoomObject::sized(kind, 0.0, bounce - 0.7, w, 1.4), panel_at_the_back(lay.room, 0.5)];
        // Only the left wall is left for the panel: the right one has a window all along.
        lay.objects.push(RoomObject::sized(ObjectKind::Window, 4.4, 0.0, 0.1, 6.0));
        let found = place(&lay);
        let o = found.layout.objects[1];
        let over = o.x < 0.01 && o.y < bounce && o.y + o.d > bounce;
        (over, found.layout)
    };
    for (kind, w) in [(ObjectKind::Window, 0.1), (ObjectKind::Door, 0.8), (ObjectKind::Cabinet, 0.4)] {
        let (over, lay) = in_the_way(kind, w);
        assert!(!over, "{kind:?}: {:?}", lay.objects);
        let panel = lay.objects[1];
        let mut rest = lay.clone();
        rest.objects[1].disabled = true;
        assert!(is_clear(&rest, lay.room, &panel), "{kind:?}: {panel:?}");
    }
    // A low sofa does not reach the panel's bottom edge once the panel hangs high enough.
    let mut lay = base.clone();
    let panel = RoomObject { bottom: Some(0.9), ..panel_at_the_back(lay.room, 0.5) };
    lay.objects = vec![RoomObject::sized(ObjectKind::Sofa, 0.0, bounce - 1.0, 0.9, 2.0), panel];
    lay.objects.push(RoomObject::sized(ObjectKind::Window, 4.4, 0.0, 0.1, 6.0));
    let o = place(&lay).layout.objects[1];
    assert!(o.x < 0.01 && o.y < bounce && o.y + o.d > bounce, "{o:?}");
}

#[test]
fn the_leaves_of_a_double_door_keep_the_wall_beside_it() {
    let lay = stereo(room());
    let door = RoomObject { double_door: true, ..RoomObject::sized(ObjectKind::Door, 0.0, 2.0, 0.5, 1.0) };
    let seg = *lay.room.wall_segments().iter().find(|s| wall_from_side(s.side) == Wall::Left).unwrap();
    let panel = RoomObject::sized(ObjectKind::Panel10, 0.0, 0.0, 0.1, 0.6);
    assert_eq!(taken_by(lay.room, &panel, &seg, &door), Some((1.5, 3.5)));
    let single = RoomObject { double_door: false, ..door };
    assert_eq!(taken_by(lay.room, &panel, &seg, &single), Some((2.0, 3.0)));
}

#[test]
fn panels_hang_only_on_real_walls_of_an_l_shaped_room_with_a_bay() {
    let bay = Bay::new(SlopeWall::Front);
    let footprint = Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.0, cut_length: 2.5 };
    let room = RoomDims::new(7.0, 8.0, 2.6).with_footprint(footprint).with_bay(Some(bay));
    let mut lay = stereo(room);
    lay.objects = (0..5)
        .map(|i| RoomObject::sized(ObjectKind::Panel10, 0.5 + i as f64, room.length - 0.1, 0.6, 0.1).clamped(room))
        .collect();
    let found = place(&lay);
    for (k, &o) in found.layout.objects.iter().enumerate() {
        let mut rest = found.layout.clone();
        rest.objects[k].disabled = true;
        assert!(is_clear(&rest, room, &o), "{k}: {o:?}");
    }
}

#[test]
fn the_seat_and_speakers_are_placed_first_and_the_panels_for_the_result() {
    let mut lay = stereo(room());
    lay.seat.y = 5.2;
    lay.objects = vec![panel_at_the_back(lay.room, 0.3), panel_at_the_back(lay.room, 3.5)];
    let all = OptimizeWhat { seat: true, mains: true, subs: true };
    let found = auto_place(&lay, all, true, &AtomicBool::new(false)).unwrap();
    assert_ne!(found.layout.seat, lay.seat);
    assert!(analyze(&found.layout).scores.overall > analyze(&lay).scores.overall);
    assert_eq!(found.panels_moved, 2);
    assert!(treated(&found.layout) >= 2, "{:?}", found.layout.objects);
    assert!(movable_clear_of_objects(&found.layout, lay.room, all));
}

#[test]
fn only_what_is_chosen_moves() {
    let mut lay = Layout::preset(room(), LayoutPreset::StereoSub);
    lay.seat.y = 5.2;
    lay.objects = vec![panel_at_the_back(lay.room, 0.3)];
    let run = |what: OptimizeWhat, treatment: bool| {
        auto_place(&lay, what, treatment, &AtomicBool::new(false)).unwrap().layout
    };
    let seat_only = run(OptimizeWhat { seat: true, ..NONE }, false);
    assert_ne!(seat_only.seat, lay.seat);
    assert_eq!(Layout { seat: lay.seat, ..seat_only }, lay);
    let subs_only = run(OptimizeWhat { subs: true, ..NONE }, false);
    assert_eq!((subs_only.seat, &subs_only.objects), (lay.seat, &lay.objects));
    for (a, b) in lay.speakers.iter().zip(&subs_only.speakers).filter(|(a, _)| !a.role.is_sub()) {
        assert_eq!(a, b);
    }
    let panels_only = run(NONE, true);
    assert_eq!((panels_only.seat, &panels_only.speakers), (lay.seat, &lay.speakers));
    assert_ne!(panels_only.objects, lay.objects);
    assert_eq!(run(NONE, false), lay);
}

#[test]
fn a_cancelled_search_gives_nothing() {
    let mut lay = stereo(room());
    lay.objects = vec![panel_at_the_back(lay.room, 0.3)];
    assert_eq!(auto_place(&lay, NONE, true, &AtomicBool::new(true)), None);
}

#[test]
fn a_pin_is_saved_only_when_set_and_older_files_still_load() {
    let o = panel_at_the_back(room(), 0.3);
    let text = serde_json::to_string(&o).unwrap();
    assert!(!text.contains("pinned"), "{text}");
    assert_eq!(serde_json::from_str::<RoomObject>(&text).unwrap(), o);
    let pinned = RoomObject { pinned: true, ..o };
    assert_eq!(serde_json::from_str::<RoomObject>(&serde_json::to_string(&pinned).unwrap()).unwrap(), pinned);
}

#[test]
fn the_reflections_are_those_of_the_simulation() {
    let mut lay = Layout::preset(room(), LayoutPreset::StereoSub);
    lay.objects = vec![RoomObject::sized(ObjectKind::Window, 0.0, 1.2, 0.1, 1.2), panel_at_the_back(lay.room, 0.3)];
    let opts = crate::acoustics::SimOptions { rays: 64, ..Default::default() };
    let simulated = crate::acoustics::simulate(&lay, &opts, &AtomicBool::new(false)).unwrap();
    let expected: Vec<EarlyReflection> = simulated.speakers.into_iter().flat_map(|s| s.reflections).collect();
    assert_eq!(first_reflections_at(&lay, &[lay.seat])[0], expected);
    // A disabled speaker does not play, so it has no reflections to treat.
    lay.speakers[0].disabled = true;
    let left = first_reflections_at(&lay, &[lay.seat]).remove(0);
    assert!(!left.is_empty() && left.iter().all(|r| r.speaker != 0));
}

#[test]
fn panels_that_fill_a_wall_never_end_up_in_one_another() {
    // The left wall has 1.9 m of open wall with three panels side by side; windows take the rest.
    let mut lay = stereo(room());
    let window = |x: f64, y: f64, w: f64, d: f64| RoomObject::sized(ObjectKind::Window, x, y, w, d);
    for start in [0.6, 0.9, 1.2, 1.5] {
        lay.objects = vec![
            window(0.0, 0.0, 0.1, start),
            window(0.0, start + 1.9, 0.1, 6.0 - start - 1.9),
            window(4.4, 0.0, 0.1, 6.0),
            window(0.0, 0.0, 4.5, 0.1),
            window(0.0, 5.9, 4.5, 0.1),
        ];
        lay.objects
            .extend((0..3).map(|i| RoomObject::sized(ObjectKind::Panel10, 0.0, start + 0.6 * i as f64, 0.1, 0.6)));
        let found = place(&lay).layout;
        for (i, a) in found.objects.iter().enumerate().skip(5) {
            for b in &found.objects[i + 1..] {
                assert!((a.y - b.y).abs() >= 0.6 - 1e-6, "{start}: {:?}", &found.objects[5..]);
            }
        }
    }
}

#[test]
fn a_panel_close_behind_the_seat_stays_when_it_does_its_work_there() {
    let mut lay = stereo(room());
    lay.seat.y = 5.65;
    // 25 cm behind the ears: nearer than Auto-place would hang one, but nothing is in the way.
    lay.objects = vec![panel_at_the_back(lay.room, lay.seat.x - 0.3)];
    let seat_wall = |l: &Layout| Ears::new(l, lay.room).energy(&Ears::new(l, lay.room).reflections(l));
    let found = place(&lay);
    assert!(seat_wall(&found.layout) <= seat_wall(&lay) + 1e-9, "{:?}", found.layout.objects);
}

#[test]
fn a_ceiling_panel_keeps_off_a_speaker_under_the_ceiling() {
    let mut lay = stereo(room());
    lay.speakers[0].pos.z = 2.35;
    let panel = RoomObject {
        air_gap: Some(0.15),
        ..RoomObject::ceiling_panel(ObjectKind::Panel15, lay.speakers[0].pos.x, lay.speakers[0].pos.y, true)
    };
    assert!(!is_free(&lay, lay.room, &panel, true));
    lay.speakers[0].pos.z = 1.0;
    assert!(is_free(&lay, lay.room, &panel, true));
}

#[test]
fn under_a_sloped_ceiling_a_panel_is_checked_at_the_height_it_really_hangs() {
    // 1.5 m high at the left wall: the panel set to hang at 1.6 m is pushed down, over the window.
    let room = RoomDims::slanted(4.5, 6.0, 1.5, 3.0, SlopeWall::Right);
    let room = if room.ceiling_height_at(0.0, 3.0) < 2.0 {
        room
    } else {
        RoomDims::slanted(4.5, 6.0, 1.5, 3.0, SlopeWall::Left)
    };
    assert!(room.ceiling_height_at(0.0, 3.0) < 2.0);
    let seg = *room.wall_segments().iter().find(|s| wall_from_side(s.side) == Wall::Left).unwrap();
    let panel = RoomObject { h: 0.6, bottom: Some(1.6), ..RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 0.6) };
    let window = RoomObject { h: 1.48, ..RoomObject::sized(ObjectKind::Window, 0.0, 1.0, 0.1, 2.0) };
    assert_eq!(taken_by(room, &panel, &seg, &window), Some((1.0, 3.0)));
}

#[test]
fn a_pinned_seat_beside_furniture_does_not_keep_the_speakers_on_theirs() {
    let mut lay = stereo(room());
    lay.seat_pinned = true;
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Cabinet, lay.seat.x + 0.2, lay.seat.y - 0.3, 0.5, 0.6),
        RoomObject::sized(ObjectKind::Bed, lay.speakers[0].pos.x - 0.4, lay.speakers[0].pos.y - 0.4, 0.8, 0.8),
        panel_at_the_back(lay.room, 0.3),
    ];
    let what = OptimizeWhat { seat: true, mains: true, subs: true };
    assert!(blocked_by_objects(&lay));
    let found = auto_place(&lay, what, true, &AtomicBool::new(false)).unwrap().layout;
    assert!(!blocked_by_objects(&found), "{:?}", found.speakers);
    assert_eq!(found.seat, lay.seat);
}
