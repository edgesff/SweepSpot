//! [`optimize_keeping`]: locked distances of the listening triangle stay as they are.

use super::*;
use std::sync::atomic::AtomicBool;

/// Left–Right spacing across the floor and mean seat distance of `lay`, m.
fn triangle(lay: &Layout) -> (f64, f64) {
    let (li, ri) = find_lr(&lay.speakers).unwrap();
    let (l, r) = (lay.speakers[li].pos, lay.speakers[ri].pos);
    ((l.x - r.x).hypot(l.y - r.y), 0.5 * (l.dist(&lay.seat) + r.dist(&lay.seat)))
}

const LOCKS: [KeepDistances; 3] = [
    KeepDistances { lr: true, head: false },
    KeepDistances { lr: false, head: true },
    KeepDistances { lr: true, head: true },
];

#[test]
fn auto_place_keeps_a_locked_distance_facing_any_wall_or_corner() {
    let base = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    let cancel = AtomicBool::new(false);
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    for anchor in Anchor::ALL {
        let lay = base.arrange(anchor);
        let (spacing, head) = triangle(&lay);
        for keep in LOCKS {
            let out = optimize_keeping(&lay, what, keep, &cancel).unwrap();
            let (s, h) = triangle(&out);
            let ctx = format!("{anchor:?} {keep:?}: spacing {spacing:.3} -> {s:.3}, distance {head:.3} -> {h:.3}");
            if keep.lr {
                assert!((s - spacing).abs() < 0.005, "{ctx}");
            }
            if keep.head {
                assert!((h - head).abs() < 0.005, "{ctx}");
            }
            assert_eq!(out.anchor(), anchor, "{ctx}");
        }
    }
}

#[test]
fn a_locked_triangle_still_moves_to_a_better_place() {
    // The whole triangle pushed towards the left wall.
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    lay.seat.x -= 1.2;
    for sp in &mut lay.speakers {
        sp.pos.x -= 1.2;
    }
    let (spacing, head) = triangle(&lay);
    let keep = KeepDistances { lr: true, head: true };
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let out = optimize_keeping(&lay, what, keep, &AtomicBool::new(false)).unwrap();
    let (s, h) = triangle(&out);
    assert!((s - spacing).abs() < 0.005 && (h - head).abs() < 0.005, "{spacing:.3} {head:.3} -> {s:.3} {h:.3}");
    assert!(out.seat.x > lay.seat.x + 0.3, "seat x {:.2} -> {:.2}", lay.seat.x, out.seat.x);
    assert!(analyze(&out).scores.overall > analyze(&lay).scores.overall);
}

#[test]
fn a_seat_moved_alone_stays_at_the_locked_distance() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    lay.seat.y += 0.8;
    let cancel = AtomicBool::new(false);
    let keep = KeepDistances { lr: false, head: true };
    // Speakers not chosen, pinned speakers, and pinned speakers standing staggered: only the
    // seat moves, as far from each of them.
    let seat_only = OptimizeWhat { seat: true, mains: false, subs: false };
    let mut pinned = lay.clone();
    for sp in &mut pinned.speakers {
        sp.pinned = true;
    }
    let mut staggered = pinned.clone();
    let (_, ri) = find_lr(&staggered.speakers).unwrap();
    staggered.speakers[ri].pos.y += 0.4;
    let all = OptimizeWhat { seat: true, mains: true, subs: false };
    for (start, what) in [(&lay, seat_only), (&pinned, all), (&staggered, all)] {
        let (_, head) = triangle(start);
        let out = optimize_keeping(start, what, keep, &cancel).unwrap();
        assert_eq!(out.speakers, start.speakers);
        let (_, h) = triangle(&out);
        assert!((h - head).abs() < 0.005, "{head:.3} -> {h:.3}");
        let (li, ri) = find_lr(&out.speakers).unwrap();
        let (dl, dr) = (out.speakers[li].pos.dist(&out.seat), out.speakers[ri].pos.dist(&out.seat));
        assert!((dl - dr).abs() < 0.005, "{dl:.3} {dr:.3}");
    }
}

#[test]
fn a_centre_speaker_keeps_its_distance_with_the_head_lock() {
    let lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Surround51);
    let ci = lay.speakers.iter().position(|s| s.role == Role::Center).unwrap();
    let before = lay.speakers[ci].pos.dist(&lay.seat);
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let out = optimize_keeping(&lay, what, KeepDistances { lr: false, head: true }, &AtomicBool::new(false)).unwrap();
    let after = out.speakers[ci].pos.dist(&out.seat);
    assert!((after - before).abs() < 0.005, "{before:.3} -> {after:.3}");
}

#[test]
fn a_lock_without_left_and_right_keeps_the_seat_and_speakers() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::StereoSub);
    let ri = lay.speakers.iter().position(|s| s.role == Role::Right).unwrap();
    lay.speakers[ri].disabled = true;
    let what = OptimizeWhat { seat: true, mains: true, subs: true };
    let out = optimize_keeping(&lay, what, KeepDistances { lr: false, head: true }, &AtomicBool::new(false)).unwrap();
    assert_eq!(out.seat, lay.seat);
    for (a, b) in out.speakers.iter().zip(&lay.speakers) {
        if !a.role.is_sub() {
            assert_eq!(a.pos, b.pos);
        }
    }
}

#[test]
fn a_cabinet_through_the_wall_comes_back_at_the_locked_spacing() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    let (li, ri) = find_lr(&lay.speakers).unwrap();
    // Left pokes through the left wall; Right mirrors it about the seat.
    lay.speakers[li].pos.x = 0.02;
    lay.speakers[ri].pos.x = 2.0 * lay.seat.x - 0.02;
    let (spacing, head) = triangle(&lay);
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let out = optimize_keeping(&lay, what, KeepDistances { lr: true, head: true }, &AtomicBool::new(false)).unwrap();
    let (s, h) = triangle(&out);
    assert!((s - spacing).abs() < 0.005 && (h - head).abs() < 0.005, "{spacing:.3} {head:.3} -> {s:.3} {h:.3}");
}

#[test]
fn a_locked_triangle_with_a_cabinet_through_the_wall_moves_clear_of_it() {
    // The whole triangle pushed left until Left pokes through the left wall.
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    let (li, _) = find_lr(&lay.speakers).unwrap();
    let dx = lay.speakers[li].pos.x - 0.02;
    lay.seat.x -= dx;
    for sp in &mut lay.speakers {
        sp.pos.x -= dx;
    }
    let (spacing, head) = triangle(&lay);
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let keep = KeepDistances { lr: true, head: true };
    // As it is, the layout cannot be the result: only a valid one can.
    let room = safe_room(lay.room);
    let kept = KeptTriangle::new(&lay, KeptLengths::of(&lay, keep, None), &classify_speakers(&lay), what);
    assert!(!kept.start_counts(&lay, room, what));
    assert!(KeptTriangle::default().start_counts(&lay, room, what));
    let out = optimize_keeping(&lay, what, keep, &AtomicBool::new(false)).unwrap();
    let (s, h) = triangle(&out);
    assert!((s - spacing).abs() < 0.005 && (h - head).abs() < 0.005, "{spacing:.3} {head:.3} -> {s:.3} {h:.3}");
    assert!(candidate_valid(&out, room, what), "Left at x = {:.2}", out.speakers[li].pos.x);
}

#[test]
fn the_left_right_lock_without_left_and_right_holds_nothing_back() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    let ri = lay.speakers.iter().position(|s| s.role == Role::Right).unwrap();
    lay.speakers[ri].disabled = true;
    lay.seat.x -= 1.0;
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let cancel = AtomicBool::new(false);
    let free = optimize_keeping(&lay, what, KeepDistances::default(), &cancel).unwrap();
    assert_ne!(free, lay);
    assert_eq!(optimize_keeping(&lay, what, KeepDistances { lr: true, head: false }, &cancel).unwrap(), free);
}

#[test]
fn auto_place_with_panels_keeps_a_locked_triangle() {
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.5, 2.6), LayoutPreset::Stereo);
    lay.seat.x -= 1.0;
    for sp in &mut lay.speakers {
        sp.pos.x -= 1.0;
    }
    lay.objects = vec![RoomObject::sized(ObjectKind::Panel10, 2.5, 3.0, 0.1, 0.6)];
    let (spacing, head) = triangle(&lay);
    let what = OptimizeWhat { seat: true, mains: true, subs: false };
    let keep = KeepDistances { lr: true, head: true };
    let out = auto_place_keeping(&lay, what, true, keep, None, &AtomicBool::new(false)).unwrap().layout;
    let (s, h) = triangle(&out);
    assert!((s - spacing).abs() < 0.005 && (h - head).abs() < 0.005, "{spacing:.3} {head:.3} -> {s:.3} {h:.3}");
}
