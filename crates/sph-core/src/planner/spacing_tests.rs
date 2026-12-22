//! Tests of the rules for how far apart Auto-place sets Left, Right and the seat.

use super::*;
use crate::room::{Bay, CutoutCorner, Footprint};

const ALL: OptimizeWhat = OptimizeWhat { seat: true, mains: true, subs: true };
const FREE: KeepDistances = KeepDistances { lr: false, head: false };
const FT: f64 = 0.3048;

fn stereo(width_ft: f64, length_ft: f64) -> Layout {
    Layout::preset(RoomDims::new(width_ft * FT, length_ft * FT, 8.0 * FT), LayoutPreset::Stereo)
}

fn run(lay: &Layout, keep: KeepDistances, rules: Option<SpacingRules>) -> (Layout, SpacingFound) {
    optimize_spaced(lay, ALL, keep, rules, &AtomicBool::new(false)).unwrap()
}

/// `lay` with Left, Right and the seat close together in the middle of the room.
fn huddled(lay: &Layout) -> Layout {
    let mut l = lay.clone();
    let (x, y) = (0.5 * l.room.width, 0.5 * l.room.length);
    (l.seat.x, l.seat.y) = (x, y + 0.6);
    for (i, dx) in [(0, -0.45), (1, 0.45)] {
        (l.speakers[i].pos.x, l.speakers[i].pos.y) = (x + dx, y - 0.2);
    }
    l
}

#[test]
fn the_speakers_stand_wide_apart_in_rooms_of_any_size() {
    let rules = SpacingRules::default();
    for (w, l) in [(8.0, 10.0), (10.0, 12.0), (13.0, 18.0), (18.0, 13.0), (20.0, 25.0), (30.0, 35.0)] {
        let with_sub = Layout::preset(stereo(w, l).room, LayoutPreset::StereoSub);
        let mut with_centre = stereo(w, l);
        let at = Point3::new(0.5 * w * FT, 0.6, 1.0);
        with_centre.speakers.push(PlannedSpeaker::new(Role::Center, at));
        for lay in [stereo(w, l), huddled(&stereo(w, l)), huddled(&with_sub), with_sub, huddled(&with_centre)] {
            let without = spacing(&run(&lay, FREE, None).0).unwrap();
            let (out, how) = run(&lay, FREE, Some(rules));
            let s = spacing(&out).unwrap();
            assert_ne!(how, SpacingFound::NoRoom, "{w} x {l}");
            let ratio = s.apart / s.to_seat;
            assert!((0.83 - 1e-6..=1.0 + 1e-6).contains(&ratio), "{w} x {l}: {s:?}");
            let side = (0.2 * w * FT).min(2.0 * FT);
            assert!(s.sides.0.min(s.sides.1) >= side - 1e-6 && s.apart <= 4.0 + 1e-6, "{w} x {l}: {s:?}");
            let widest = (w * FT - 2.0 * side).min(4.0);
            let least = if how == SpacingFound::Narrower { 0.4 } else { 0.9 };
            assert!(s.apart >= least * widest - 1e-6, "{w} x {l} {how:?}: {s:?}");
            // Wider than without the rules, unless that was too wide.
            assert!(s.apart > without.apart || without.apart > 4.0, "{w} x {l}: {s:?} {without:?}");
            // It is done: a second run leaves the pair as wide.
            let (again, how) = run(&out, FREE, Some(rules));
            assert_ne!(how, SpacingFound::NoRoom);
            assert!(spacing(&again).unwrap().apart >= least * widest - 1e-6);
        }
    }
}

#[test]
fn locks_and_pins_go_before_the_rules() {
    let rules = Some(SpacingRules::default());
    let lay = huddled(&stereo(18.0, 22.0));
    let was = spacing(&lay).unwrap();
    // Both distances locked: the triangle keeps its size.
    let (out, how) = run(&lay, KeepDistances { lr: true, head: true }, rules);
    let s = spacing(&out).unwrap();
    assert!((s.apart - was.apart).abs() < 0.005 && (s.to_seat - was.to_seat).abs() < 0.005, "{s:?}");
    assert_ne!(how, SpacingFound::NoRoom);
    // Only the spacing locked: the seat finds its distance to it.
    let s = spacing(&run(&lay, KeepDistances { lr: true, head: false }, rules).0).unwrap();
    assert!((s.apart - was.apart).abs() < 0.005 && s.apart / s.to_seat >= 0.83 - 1e-6, "{s:?}");
    // The seat pinned as well: the speakers come forward.
    let mut held = stereo(18.0, 26.0);
    held.seat_pinned = true;
    held.seat.y = 5.0;
    for (i, x) in [(0, -0.75), (1, 0.75)] {
        (held.speakers[i].pos.x, held.speakers[i].pos.y) = (held.seat.x + x, 1.0);
    }
    let (out, how) = run(&held, KeepDistances { lr: true, head: false }, rules);
    let s = spacing(&out).unwrap();
    assert!((s.apart - 1.5).abs() < 0.005 && s.apart / s.to_seat >= 0.83 - 1e-6 && how == SpacingFound::Set, "{s:?}");
    // Only the distance to the seat locked: as wide as that lets them be.
    for to_seat in [1.5, 2.0] {
        let mut near = stereo(18.0, 22.0);
        near.seat.y = 4.0;
        for (i, x) in [(0, -0.4), (1, 0.4)] {
            let ahead = (to_seat * to_seat - 0.16_f64).sqrt();
            (near.speakers[i].pos.x, near.speakers[i].pos.y) = (near.seat.x + x, near.seat.y - ahead);
        }
        let (out, how) = run(&near, KeepDistances { lr: false, head: true }, rules);
        let s = spacing(&out).unwrap();
        assert!((s.to_seat - to_seat).abs() < 0.005 && s.apart >= 0.9 * to_seat - 0.01, "{s:?}");
        assert_eq!(how, SpacingFound::Set);
    }
    // Facing a wall close by, there is nowhere to put them, and nothing breaks.
    let mut tight = stereo(18.0, 22.0);
    tight.seat_pinned = true;
    tight.seat.y = 0.68;
    tight.speakers.iter_mut().for_each(|s| s.pos.y = 0.30);
    assert_eq!(run(&tight, FREE, rules).1, SpacingFound::NoRoom);
    // Pinned speakers stay, and the seat goes where the triangle is right.
    let mut pinned = stereo(18.0, 22.0);
    pinned.seat.y = 20.0 * FT;
    pinned.speakers.iter_mut().for_each(|s| s.pinned = true);
    let (out, _) = run(&pinned, FREE, rules);
    assert_eq!(out.speakers, pinned.speakers);
    let s = spacing(&out).unwrap();
    assert!((0.83 - 1e-6..=1.0 + 1e-6).contains(&(s.apart / s.to_seat)), "{s:?}");
    // With everything pinned there is nothing to say.
    pinned.seat_pinned = true;
    assert_eq!(run(&pinned, FREE, rules), (pinned.clone(), SpacingFound::Kept));
}

#[test]
fn where_furniture_is_in_the_way_they_stand_as_wide_as_they_can() {
    // Tall cabinets along both side walls leave the middle 2.6 m of a 5 m wide room.
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.5), LayoutPreset::Stereo);
    lay.objects = vec![
        RoomObject::sized(ObjectKind::Cabinet, 0.0, 0.0, 1.2, 6.0),
        RoomObject::sized(ObjectKind::Cabinet, 3.8, 0.0, 1.2, 6.0),
    ];
    let (out, how) = run(&lay, FREE, Some(SpacingRules::default()));
    let s = spacing(&out).unwrap();
    assert_eq!(how, SpacingFound::Narrower, "{s:?}");
    assert!(s.apart > 1.4, "{s:?}");
    // With no place at all, everything stays.
    let blocked = SpacingRules { side_share: 0.49, side_most: 9.0, ..SpacingRules::default() };
    assert_eq!(run(&lay, FREE, Some(blocked)), (lay.clone(), SpacingFound::NoRoom));
}

#[test]
fn a_bay_an_inner_wall_or_a_corner_does_not_bring_them_together() {
    let rules = Some(SpacingRules::default());
    let room = RoomDims::new(5.5, 7.0, 2.6);
    let l_shape = Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.0, cut_length: 3.0 };
    let bay = Bay::new(SlopeWall::Front);
    let rooms = [room.with_bay(Some(bay)), RoomDims::new(8.0, 9.0, 2.6).with_footprint(l_shape).with_bay(Some(bay))];
    for room in rooms {
        let lay = Layout::preset(room, LayoutPreset::Stereo);
        let (out, how) = run(&lay, FREE, rules);
        let s = spacing(&out).unwrap();
        assert!(s.apart > 2.0 && how != SpacingFound::NoRoom, "{how:?} {s:?}");
    }
    let lay = Layout::preset(room, LayoutPreset::Stereo).arrange(Anchor::ALL[1]);
    let corner = Anchor::ALL.into_iter().find(|a| a.wall().is_none()).unwrap();
    let lay = lay.arrange(corner);
    let (out, how) = run(&lay, FREE, rules);
    let s = spacing(&out).unwrap();
    assert!(s.apart > 1.5 && how != SpacingFound::NoRoom, "{how:?} {s:?}");
    // Another shape of triangle.
    for (least_ratio, most_ratio) in [(0.60, 0.70), (1.15, 1.30)] {
        let rules = SpacingRules { least_ratio, most_ratio, ..SpacingRules::default() };
        let (out, how) = run(&lay, FREE, Some(rules));
        let s = spacing(&out).unwrap();
        assert!(how != SpacingFound::NoRoom && s.apart / s.to_seat <= most_ratio + 1e-6, "{how:?} {s:?}");
    }
}

#[test]
fn without_a_left_and_right_the_rules_say_nothing() {
    let mut lay = stereo(13.0, 18.0);
    lay.speakers[1].disabled = true;
    assert_eq!(spacing(&lay), None);
    let (out, how) = run(&lay, FREE, Some(SpacingRules::default()));
    assert_eq!((out, how), run(&lay, FREE, None));
}

#[test]
fn auto_place_takes_the_wide_layout_though_it_scores_less() {
    let lay = run(&stereo(13.0, 18.0), FREE, None).0;
    let rules = Some(SpacingRules::default());
    let mut with_panel = lay.clone();
    with_panel.objects.push(RoomObject::sized(ObjectKind::Panel10, 1.0, 18.0 * FT - 0.1, 0.6, 0.1));
    for lay in [lay, with_panel] {
        let out = auto_place_keeping(&lay, ALL, true, FREE, rules, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.spacing, SpacingFound::Set);
        assert!(analyze(&out.layout).scores.overall < analyze(&lay).scores.overall);
        assert!(spacing(&out.layout).unwrap().apart > 2.0 * spacing(&lay).unwrap().apart);
    }
}
