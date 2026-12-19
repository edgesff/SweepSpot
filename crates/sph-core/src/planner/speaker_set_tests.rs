use super::*;
use crate::room::{CutoutCorner, Footprint, RoomDims};
use crate::sub_config::SubTune;

const ALL: [LayoutPreset; 4] =
    [LayoutPreset::Stereo, LayoutPreset::StereoSub, LayoutPreset::StereoTwoSubs, LayoutPreset::Surround51];

fn living_room() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

fn roles(lay: &Layout) -> Vec<Role> {
    lay.speakers.iter().map(|s| s.role).collect()
}

fn near(a: Point3, b: Point3) -> bool {
    a.dist(&b) < 1e-6
}

/// Everything but the speakers and the remembered ones.
fn without_speakers(lay: &Layout) -> Layout {
    Layout { speakers: Vec::new(), set_aside: Vec::new(), ..lay.clone() }
}

/// A furnished, treated room with a moved seat and changed settings.
fn furnished(preset: LayoutPreset) -> Layout {
    let mut lay = Layout::preset(living_room(), preset);
    lay.seat = Point3::new(2.3, 3.9, 1.05);
    lay.seat_pinned = true;
    lay.crossover_hz = 70.0;
    lay.area = 2;
    lay.rt60_s = 0.3;
    lay.objects.push(RoomObject::new(ObjectKind::Sofa, 2.3, 4.4));
    lay.objects.push(RoomObject::new(ObjectKind::Rug, 2.25, 3.0));
    lay.objects.push(RoomObject::new(ObjectKind::Soffit, 0.25, 0.25));
    lay.objects.push(RoomObject::new(ObjectKind::Panel10, 0.1, 2.0));
    lay.panels.push(Panel { wall: Wall::Left, at: 2.0, width: PANEL_WIDTH_M, coord: None });
    lay.panels.push(Panel { wall: Wall::Right, at: 2.0, width: PANEL_WIDTH_M, coord: None });
    lay
}

/// Every speaker stands inside the room with its whole cabinet clear of the walls.
fn assert_all_fit(lay: &Layout) {
    let frame = lay.aim_frame();
    for sp in &lay.speakers {
        assert!(lay.room.contains_xy(sp.pos.x, sp.pos.y), "{:?} outside the room at {:?}", sp.role, sp.pos);
        let clamped = clamp_speaker_pos(lay.room, lay.seat, frame, sp, 0.0);
        assert!(near(clamped, sp.pos), "{:?} cabinet crosses a wall at {:?}", sp.role, sp.pos);
    }
}

#[test]
fn preset_roles_list_the_speakers_preset_places_in_order() {
    for p in ALL {
        assert_eq!(roles(&Layout::preset(living_room(), p)), p.roles(), "{p:?}");
    }
}

#[test]
fn choosing_the_layout_already_in_use_changes_nothing() {
    for p in ALL {
        let mut lay = furnished(p);
        lay.speakers[0].pos.x += 0.3;
        lay.set_aside.push(SetAsideSpeaker { index: 2, speaker: PlannedSpeaker::new(Role::Center, lay.seat) });
        assert_eq!(lay.with_speaker_preset(p), lay, "{p:?}");
    }
}

#[test]
fn adding_a_sub_and_going_back_restores_the_stereo_layout_bit_for_bit() {
    let stereo = furnished(LayoutPreset::Stereo);
    let with_sub = stereo.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(roles(&with_sub), [Role::Left, Role::Right, Role::Sub]);
    assert_eq!(with_sub.speakers[..2], stereo.speakers[..], "the stereo pair must not move");
    assert_eq!(without_speakers(&with_sub), without_speakers(&stereo));

    let back = with_sub.with_speaker_preset(LayoutPreset::Stereo);
    assert_eq!(back.speakers, stereo.speakers);
    assert_eq!(without_speakers(&back), without_speakers(&stereo));
    assert_eq!(back.set_aside.len(), 1);
    assert_eq!(back.set_aside[0].speaker, with_sub.speakers[2]);

    // Adding the sub again brings back the same sub, not a new one.
    assert_eq!(back.with_speaker_preset(LayoutPreset::StereoSub), with_sub);
}

#[test]
fn a_tuned_sub_taken_away_comes_back_exactly_as_it_was() {
    let mut lay = furnished(LayoutPreset::StereoSub);
    let sub = &mut lay.speakers[2];
    sub.pos = Point3::new(0.6, 5.5, 0.3);
    sub.sub_tune = SubTune { delay_ms: 3.5, invert: true, phase_deg: 45.0, gain_db: -2.0 };
    sub.sub_facing = Some(Wall::Back);
    sub.disabled = true;
    sub.pinned = true;
    sub.cabinet_m = 0.5;
    lay.speakers[0].kind = SpeakerKind::Tower;
    lay.speakers[0].toe_deg = Some(12.0);

    let stereo = lay.with_speaker_preset(LayoutPreset::Stereo);
    assert_eq!(roles(&stereo), [Role::Left, Role::Right]);
    // Round trip: the whole layout, remembered speakers included, is as before.
    assert_eq!(stereo.with_speaker_preset(LayoutPreset::StereoSub), lay);
}

#[test]
fn surround_and_back_to_stereo_restores_the_stereo_layout_and_the_reverse_keeps_order() {
    let stereo = furnished(LayoutPreset::Stereo);
    let surround = stereo.with_speaker_preset(LayoutPreset::Surround51);
    assert_eq!(roles(&surround), LayoutPreset::Surround51.roles());
    assert_eq!(surround.speakers[..2], stereo.speakers[..]);
    let back = surround.with_speaker_preset(LayoutPreset::Stereo);
    assert_eq!(back.speakers, stereo.speakers);
    assert_eq!(without_speakers(&back), without_speakers(&stereo));
    assert_eq!(back.set_aside.len(), 4);

    // 5.1 → Stereo + sub → 5.1 puts centre and surrounds back at their places in the list.
    let mut five = furnished(LayoutPreset::Surround51);
    five.speakers[2].pos.y += 0.2;
    five.speakers[4].toe_deg = Some(-5.0);
    let two_one = five.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(roles(&two_one), [Role::Left, Role::Right, Role::Sub]);
    assert_eq!(two_one.speakers[2], five.speakers[3], "the sub stays");
    assert_eq!(two_one.with_speaker_preset(LayoutPreset::Surround51), five);
}

#[test]
fn moved_speakers_stay_moved_and_new_ones_follow_the_seat_and_the_pair() {
    let mut lay = furnished(LayoutPreset::Stereo);
    lay.seat = Point3::new(2.25, 4.2, 1.1);
    let dy = 0.4;
    for sp in &mut lay.speakers {
        sp.pos.y += dy;
    }
    lay.speakers[0].toe_deg = Some(5.0);
    let surround = lay.with_speaker_preset(LayoutPreset::Surround51);
    assert_eq!(surround.speakers[..2], lay.speakers[..]);
    assert_eq!(surround.seat, lay.seat);

    // The preset's own centre and front sub sit at the same offsets from the pair, its
    // surrounds at the same offsets from the seat.
    let model = Layout::preset(living_room(), LayoutPreset::Surround51);
    let shift = |p: Point3, dx: f64, dy: f64| Point3::new(p.x + dx, p.y + dy, p.z);
    let centre = shift(model.speakers[2].pos, 0.0, dy);
    assert!(near(surround.speakers[2].pos, centre), "{:?} vs {centre:?}", surround.speakers[2].pos);
    let sub = shift(model.speakers[3].pos, 0.0, dy);
    assert!(near(surround.speakers[3].pos, sub), "{:?} vs {sub:?}", surround.speakers[3].pos);
    let (sdx, sdy) = (lay.seat.x - model.seat.x, lay.seat.y - model.seat.y);
    for k in [4, 5] {
        let want = shift(model.speakers[k].pos, sdx, sdy);
        assert!(
            near(surround.speakers[k].pos, want),
            "{:?}: {:?} vs {want:?}",
            surround.speakers[k].role,
            surround.speakers[k].pos
        );
    }
    assert_all_fit(&surround);
}

#[test]
fn furniture_treatment_seat_room_and_settings_stay_through_every_switch() {
    let start = furnished(LayoutPreset::StereoSub);
    let mut lay = start.clone();
    for p in [
        LayoutPreset::Surround51,
        LayoutPreset::Stereo,
        LayoutPreset::StereoTwoSubs,
        LayoutPreset::StereoSub,
        LayoutPreset::Surround51,
        LayoutPreset::StereoTwoSubs,
    ] {
        lay = lay.with_speaker_preset(p);
        // New speakers go to the end of the list.
        let mut got = roles(&lay);
        let mut want = p.roles().to_vec();
        got.sort_by_key(|r| *r as u8);
        want.sort_by_key(|r| *r as u8);
        assert_eq!(got, want, "{p:?}");
        assert_eq!(without_speakers(&lay), without_speakers(&start), "{p:?}");
        assert_all_fit(&lay);
    }
    // Going back to where it started gives the starting speakers again.
    assert_eq!(lay.with_speaker_preset(LayoutPreset::StereoSub).speakers, start.speakers);
}

#[test]
fn two_subs_to_one_keeps_the_first_and_remembers_the_second() {
    let mut two = furnished(LayoutPreset::StereoTwoSubs);
    two.speakers[2].disabled = true;
    two.speakers[3].sub_tune.gain_db = -3.0;
    let one = two.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(one.speakers[..], two.speakers[..3], "the disabled first sub stays, still disabled");
    assert!(one.speakers[2].disabled);
    assert_eq!(one.set_aside, [SetAsideSpeaker { index: 3, speaker: two.speakers[3] }]);
    assert_eq!(one.with_speaker_preset(LayoutPreset::StereoTwoSubs), two);

    // Both subs taken away come back in the order they were in.
    let stereo = two.with_speaker_preset(LayoutPreset::Stereo);
    assert_eq!(stereo.set_aside.len(), 2);
    let one_again = stereo.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(one_again.speakers[2], two.speakers[2]);
    assert_eq!(one_again.with_speaker_preset(LayoutPreset::StereoTwoSubs), two);
}

#[test]
fn disabled_speakers_are_kept_and_remembered_as_disabled() {
    let mut five = furnished(LayoutPreset::Surround51);
    five.speakers[2].disabled = true; // centre
    five.speakers[0].disabled = true; // left
    let stereo = five.with_speaker_preset(LayoutPreset::Stereo);
    assert!(stereo.speakers[0].disabled, "a kept speaker keeps its state");
    let centre = stereo.set_aside.iter().find(|s| s.speaker.role == Role::Center).unwrap();
    assert!(centre.speaker.disabled);
    let back = stereo.with_speaker_preset(LayoutPreset::Surround51);
    assert!(back.speakers[2].disabled);
    assert_eq!(back, five);
}

#[test]
fn speakers_no_preset_has_are_taken_away_and_remembered() {
    let mut lay = furnished(LayoutPreset::StereoSub);
    lay.speakers.push(PlannedSpeaker::new(Role::Other, Point3::new(2.25, 0.5, 1.0)));
    lay.speakers.push(PlannedSpeaker::new(Role::RearLeft, Point3::new(1.0, 5.6, 1.2)));
    let out = lay.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(roles(&out), [Role::Left, Role::Right, Role::Sub]);
    assert_eq!(out.set_aside.iter().map(|s| s.speaker).collect::<Vec<_>>(), lay.speakers[3..]);
}

#[test]
fn only_the_most_recent_speakers_taken_away_are_remembered() {
    let mut lay = furnished(LayoutPreset::Stereo);
    for i in 0..SET_ASIDE_MAX + 4 {
        lay.speakers.push(PlannedSpeaker::new(Role::Other, Point3::new(1.0 + 0.1 * i as f64, 2.0, 1.0)));
    }
    let out = lay.with_speaker_preset(LayoutPreset::Stereo);
    assert_eq!(out.set_aside.len(), SET_ASIDE_MAX);
    assert_eq!(out.set_aside[0].index, 2);
}

#[test]
fn an_l_shaped_room_gets_new_speakers_on_the_floor() {
    let room = RoomDims::new(5.0, 6.5, 2.5).with_footprint(Footprint::LShape {
        corner: CutoutCorner::BackRight,
        cut_width: 2.0,
        cut_length: 2.5,
    });
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    lay.objects.push(RoomObject::new(ObjectKind::Sofa, 1.5, 4.8));
    // Seat near the cutout so the right surround's preset spot falls inside it.
    lay.seat = Point3::new(2.8, 3.9, 1.1);
    let before = without_speakers(&lay);
    for p in [LayoutPreset::Surround51, LayoutPreset::StereoTwoSubs, LayoutPreset::StereoSub] {
        let out = lay.with_speaker_preset(p);
        assert_eq!(roles(&out), p.roles(), "{p:?}");
        assert_eq!(out.speakers[..2], lay.speakers[..]);
        assert_eq!(without_speakers(&out), before);
        assert_all_fit(&out);
    }
}

#[test]
fn a_small_room_puts_new_speakers_as_close_as_it_allows() {
    let room = RoomDims::new(2.4, 2.8, 2.3);
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    // Seat pushed against the back wall and the pair spread wide: the preset's surround and
    // back-sub spots relative to them lie outside the walls.
    lay.seat = Point3::new(1.2, 2.6, 1.1);
    lay.speakers[0].pos.x = 0.3;
    lay.speakers[1].pos.x = 2.1;
    for p in [LayoutPreset::Surround51, LayoutPreset::StereoTwoSubs] {
        let out = lay.with_speaker_preset(p);
        assert_eq!(roles(&out), p.roles(), "{p:?}");
        assert_eq!(out.speakers[..2], lay.speakers[..]);
        assert_all_fit(&out);
        assert_eq!(out.with_speaker_preset(LayoutPreset::Stereo).speakers, lay.speakers);
    }
}

#[test]
fn a_restored_speaker_moves_inside_a_room_that_shrank() {
    let lay = Layout::preset(living_room(), LayoutPreset::StereoTwoSubs);
    let mut stereo = lay.with_speaker_preset(LayoutPreset::Stereo);
    // The back sub stood near the 6 m back wall; the room is now 4 m long.
    stereo.room = RoomDims::new(4.5, 4.0, 2.6);
    stereo.clamp_into_room();
    let back = stereo.with_speaker_preset(LayoutPreset::StereoTwoSubs);
    assert_eq!(roles(&back), LayoutPreset::StereoTwoSubs.roles());
    assert!(back.speakers[3].pos.y < 4.0);
    assert_all_fit(&back);
}

#[test]
fn new_speakers_are_placed_symmetrically_about_a_turned_mirror_axis() {
    for (room, anchor) in [
        (RoomDims::new(6.0, 5.0, 2.6), Anchor::LeftWall),
        (RoomDims::new(5.0, 6.0, 2.6), Anchor::BackWall),
        (RoomDims::new(7.0, 7.0, 2.6), Anchor::FrontLeft),
    ] {
        let lay = Layout::preset(room, LayoutPreset::Stereo).arrange(anchor);
        let axis = lay.mirror_axis();
        let out = lay.with_speaker_preset(LayoutPreset::Surround51);
        assert_eq!(out.speakers[..2], lay.speakers[..], "{anchor:?}");
        assert_eq!(out.mirror_axis(), axis, "{anchor:?}: the new speakers keep the facing");
        let c = out.speakers[2].pos;
        assert!(near(out.mirror_point(c), c), "{anchor:?}: centre {c:?} off the axis");
        let (sl, sr) = (out.speakers[4].pos, out.speakers[5].pos);
        assert!(near(out.mirror_point(sl), sr), "{anchor:?}: {sl:?} and {sr:?} not mirrored");
        assert_eq!(out.mirror_of(4), Some(5));
        // The left surround is on the listener's left.
        let lv = left_of(axis);
        assert!((sl.x - out.seat.x) * lv.0 + (sl.y - out.seat.y) * lv.1 > 0.5, "{anchor:?}");
        // The centre is in front of the seat, the surrounds beside or just behind it.
        assert!((c.x - out.seat.x) * axis.0 + (c.y - out.seat.y) * axis.1 > 1.0, "{anchor:?}");
        assert_all_fit(&out);
    }
}

#[test]
fn moving_the_room_contents_moves_the_remembered_speakers_too() {
    let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    let mut stereo = lay.with_speaker_preset(LayoutPreset::Stereo);
    let old = stereo.set_aside[0].speaker.pos;
    stereo.shift_contents(stereo.room, 0.5, 0.25);
    let moved = stereo.set_aside[0].speaker.pos;
    assert!((moved.x - old.x - 0.5).abs() < 1e-9 && (moved.y - old.y - 0.25).abs() < 1e-9);
}

#[test]
fn remembered_speakers_are_saved_and_left_out_of_the_file_when_there_are_none() {
    let lay = furnished(LayoutPreset::StereoSub);
    let json = serde_json::to_string(&lay).unwrap();
    assert!(!json.contains("set_aside"), "an empty list is not written");
    let back: Layout = serde_json::from_str(&json).unwrap();
    assert!(back.set_aside.is_empty());

    let stereo = lay.with_speaker_preset(LayoutPreset::Stereo);
    let json = serde_json::to_string(&stereo).unwrap();
    assert!(json.contains("set_aside"));
    let back: Layout = serde_json::from_str(&json).unwrap();
    assert_eq!(back.set_aside.len(), 1);
    assert_eq!(back.set_aside[0].index, 2);
    // After a restart switching back still restores the sub.
    let restored = back.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(roles(&restored), [Role::Left, Role::Right, Role::Sub]);
    assert!(near(restored.speakers[2].pos, lay.speakers[2].pos));
    assert!(restored.set_aside.is_empty());
}
