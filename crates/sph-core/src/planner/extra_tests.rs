use super::tests::{living_room, value_at_best};
use super::*;

#[test]
fn a_stereo_pair_on_top_of_each_other_or_beside_the_head_has_no_image() {
    let room = living_room();
    let seat = Point3::new(2.25, 4.0, 1.1);
    let (normal, _, _) = image_from_lr(room, seat, Point3::new(1.0, 1.8, 1.0), Point3::new(3.5, 1.8, 1.0), &[]);
    let (stacked, _, _) = image_from_lr(room, seat, Point3::new(2.2, 1.8, 1.0), Point3::new(2.3, 1.8, 1.0), &[]);
    let (beside, _, _) = image_from_lr(room, seat, Point3::new(1.0, 4.0, 1.0), Point3::new(3.5, 4.0, 1.0), &[]);
    assert!(normal > 0.5, "{normal}");
    assert_eq!(stacked, 0.0);
    assert_eq!(beside, 0.0);

    // On the speaker map the centre line (the pair collapsing into one spot) is poor.
    let cancel = AtomicBool::new(false);
    let lay = Layout::preset(room, LayoutPreset::Stereo);
    let hm = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 8.0, &cancel).unwrap();
    let i_mid = ((lay.seat.x / room.width) * hm.nx as f64) as usize;
    let j = ((lay.speakers[0].pos.y / room.length) * hm.ny as f64) as usize;
    let mid = hm.values[j * hm.nx + i_mid];
    assert!(mid < 0.7 * value_at_best(&hm, room), "centre {mid} vs best {}", value_at_best(&hm, room));
}

#[test]
fn towers_radiate_bass_from_low_woofers() {
    let mut sp = PlannedSpeaker::new(Role::Left, Point3::new(1.0, 1.0, 0.95));
    assert_eq!(sp.bass_z(), 0.95);
    assert_eq!(sp.depth(), MAIN_DEPTH_M);
    sp.kind = SpeakerKind::Tower;
    assert_eq!(sp.bass_z(), TOWER_WOOFER_Z_M);
    assert_eq!(sp.depth(), TOWER_DEPTH_M);
    sp.woofer_z = 0.6;
    assert_eq!(sp.bass_pos(), Point3::new(1.0, 1.0, 0.6));
    // A sub never counts as a tower.
    let mut sub = PlannedSpeaker::new(Role::Sub, Point3::new(1.0, 0.3, 0.3));
    sub.kind = SpeakerKind::Tower;
    assert!(!sub.is_tower() && sub.bass_z() == 0.3);

    // The bass prediction follows the woofer height, and the floor bounce moves up.
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    lay.seat.y = 2.8; // ~2.3 m from the speakers: a stand-mount's floor bounce near 210 Hz
    let stand = analyze(&lay);
    for sp in &mut lay.speakers {
        sp.kind = SpeakerKind::Tower;
    }
    let tower = analyze(&lay);
    assert_ne!(stand.curve, tower.curve);
    assert!(stand.boundaries[0].floor_hz < 250.0, "{}", stand.boundaries[0].floor_hz);
    assert!(tower.boundaries[0].floor_hz > 350.0, "{}", tower.boundaries[0].floor_hz);
    assert!(tower.scores.boundary > stand.scores.boundary);
    assert!(stand.tips.iter().any(|t| t.text.contains("floor bounce")));
    assert!(!tower.tips.iter().any(|t| t.text.contains("floor bounce")));

    // The fast maps agree with analyze for towers (bass from the woofer height).
    let cancel = AtomicBool::new(false);
    let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
    let mut at = lay.clone();
    (at.seat.x, at.seat.y) = seat_map.best.unwrap();
    assert!((value_at_best(&seat_map, lay.room) - analyze(&at).scores.overall / 100.0).abs() < 1e-6);
    let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
    let mut at = lay.clone();
    (at.speakers[0].pos.x, at.speakers[0].pos.y) = sp_map.best.unwrap();
    let m = lay.mirror_point(at.speakers[0].pos);
    (at.speakers[1].pos.x, at.speakers[1].pos.y) = (m.x, m.y);
    assert!((value_at_best(&sp_map, lay.room) - analyze(&at).scores.overall / 100.0).abs() < 1e-6);
}

#[test]
fn liveliness_maps_to_rt60_and_back() {
    for l in Liveliness::ALL {
        assert_eq!(Liveliness::nearest(l.rt60_s()), l);
    }
    assert_eq!(Liveliness::nearest(0.4), Liveliness::Furnished);
    assert_eq!(Liveliness::nearest(1.5), Liveliness::Bare);
    assert_eq!(Liveliness::nearest(f64::NAN), Liveliness::Furnished);
    // A livelier room rings more: rougher bass.
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay.rt60_s = Liveliness::Bare.rt60_s();
    let bare = analyze(&lay).scores.rough_db;
    lay.rt60_s = Liveliness::Treated.rt60_s();
    let treated = analyze(&lay).scores.rough_db;
    assert!(bare > treated, "bare {bare} treated {treated}");
}

#[test]
fn objects_have_edges_gaps_and_stay_in_the_room() {
    let bed = RoomObject::sized(ObjectKind::Bed, 1.0, 2.0, 1.6, 2.0);
    assert_eq!(bed.centre(), (1.8, 3.0));
    assert!((bed.gap(1.8, 3.0) + 0.8).abs() < 1e-12, "inside: minus the distance to the nearest edge");
    assert!((bed.gap(0.5, 3.0) - 0.5).abs() < 1e-12);
    assert!((bed.gap(3.6, 5.4) - 1.0_f64.hypot(1.4)).abs() < 1e-12, "diagonal from a corner");
    let room = RoomDims::new(3.0, 4.0, 2.4);
    let out = RoomObject { x: 2.5, y: -1.0, ..bed }.clamped(room);
    assert_eq!((out.x, out.y, out.w, out.d), (1.4, 0.0, 1.6, 2.0));
    assert!(ObjectKind::Bed.blocks() && !ObjectKind::Rug.blocks());

    // A frame turn moves an object's centre like any point and keeps its size (turned).
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    lay.objects.push(bed);
    let canon = Frame::Left.layout_to(&lay);
    let c = Frame::Left.point_to(Point3::new(1.8, 3.0, 0.0), lay.room);
    let o = canon.objects[0];
    assert!((o.centre().0 - c.x).abs() < 1e-12 && (o.centre().1 - c.y).abs() < 1e-12);
    assert_eq!((o.w, o.d), (2.0, 1.6));
    assert_eq!(Frame::Left.layout_from(&canon, &lay), lay);

    // An open single door's leaf stays at the same end of its doorway through every turn,
    // also half way along a wall, hinged either way.
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    for (x, y) in [(2.25, 0.45), (0.45, 3.0), (4.05, 3.0), (2.25, 5.55), (1.0, 0.45), (0.45, 0.45)] {
        for (flip, side_wall) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut door = RoomObject::new(ObjectKind::Door, x, y);
            (door.open, door.hinge_flip, door.side_wall) = (true, flip, side_wall);
            lay.objects = vec![door];
            let (lo, hi) = crate::openings::door_leaf_box(room, &door).expect("a leaf");
            for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
                let canon = frame.layout_to(&lay);
                let (a, b) = crate::openings::door_leaf_box(canon.room, &canon.objects[0]).expect("a leaf");
                let a = frame.point_from(Point3::new(a[0], a[1], 0.0), room);
                let b = frame.point_from(Point3::new(b[0], b[1], 0.0), room);
                let near = |p: f64, q: f64| (p - q).abs() < 1e-9;
                assert!(
                    near(a.x.min(b.x), lo[0]) && near(a.y.min(b.y), lo[1]),
                    "{frame:?} ({x}, {y}) flip {flip} side {side_wall}"
                );
                assert!(near(a.x.max(b.x), hi[0]) && near(a.y.max(b.y), hi[1]), "{frame:?} ({x}, {y})");
            }
        }
    }

    // New objects go somewhere free.
    let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    let (pts, n) = layout_points(lay.room, &lay);
    for kind in ObjectKind::ALL {
        let (cx, cy) = lay.spot_for_object(kind);
        let (w, d) = kind.default_size();
        let o = RoomObject::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d);
        let r = lay.room;
        assert!(
            o.x >= -1e-9 && o.y >= -1e-9 && o.x + o.w <= r.width + 1e-9 && o.y + o.d <= r.length + 1e-9,
            "{kind:?} {o:?}"
        );
        if kind.blocks_seat() {
            // A crowded room (3-seat sofa): not always with room to walk round, but never on top.
            assert!(pts[..n].iter().all(|p| o.gap(p.x, p.y) > 0.1), "{kind:?} off the seats");
        }
        if kind.blocks() {
            assert!(lay.speakers.iter().all(|sp| o.gap(sp.pos.x, sp.pos.y) > 0.1), "{kind:?} off the speakers");
        }
        if kind == ObjectKind::Sofa {
            assert!(o.gap(lay.seat.x, lay.seat.y) < 0.0, "a sofa goes under the seat");
        }
    }
}

#[test]
fn auto_place_keeps_the_seat_and_speakers_off_furniture() {
    let cancel = AtomicBool::new(false);
    let room = living_room();
    let free = Layout::preset(room, LayoutPreset::StereoSub);
    let best = optimize(&free, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
    // A desk right where the free optimum put the seat, and a cabinet over the left speaker.
    let mut lay = free.clone();
    lay.objects.push(RoomObject::new(ObjectKind::Desk, best.seat.x, best.seat.y));
    let l = best.speakers[0].pos;
    lay.objects.push(RoomObject::new(ObjectKind::Cabinet, l.x, l.y));
    lay.objects.push(RoomObject::new(ObjectKind::Rug, best.seat.x, best.seat.y - 1.0));
    let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
    let (pts, n) = layout_points(opt.room, &opt);
    for o in opt.objects.iter().filter(|o| o.kind.blocks()) {
        for p in &pts[..n] {
            assert!(o.gap(p.x, p.y) >= OBJECT_SEAT_GAP_M - 1e-6, "seat on the {:?}", o.kind);
        }
    }
    for sp in &opt.speakers {
        assert!(speaker_clear_of_objects(opt.room, &opt.objects, opt.seat, opt.aim_frame(), sp), "{sp:?}");
    }
    // A speaker that starts inside a desk is moved off it.
    let mut stuck = free.clone();
    stuck.speakers[0].pinned = true; // only the sub may move (the desk clips the left cabinet too)
    stuck.speakers[1].pinned = true;
    stuck.seat_pinned = true;
    let p = stuck.speakers[2].pos;
    stuck.objects.push(RoomObject::new(ObjectKind::Desk, p.x, p.y));
    assert!(blocked_by_objects(&stuck));
    let opt = optimize(&stuck, OptimizeWhat { seat: false, mains: false, subs: true }, &cancel).unwrap();
    assert!(speaker_clear_of_objects(opt.room, &opt.objects, opt.seat, opt.aim_frame(), &opt.speakers[2]));
    assert!(!blocked_by_objects(&opt));
    stuck.speakers[2].pinned = true; // pinned: left where it is, so nothing to free
    assert!(!blocked_by_objects(&stuck));

    // The best spot on the seat map is not on the desk either.
    let map = heatmap(&lay, MapKind::Seat, 6.0, &cancel).unwrap();
    let (bx, by) = map.best.unwrap();
    assert!(lay.objects[0].gap(bx, by) >= OBJECT_SEAT_GAP_M - 1e-6);
    // Furniture does not change the bass, stereo-image, or boundary models (rugs/furniture only affect early reflections).
    let s_lay = analyze(&lay).scores;
    let s_free = analyze(&free).scores;
    assert_eq!(s_lay.bass, s_free.bass);
    assert_eq!(s_lay.rough_db, s_free.rough_db);
    assert_eq!(s_lay.consistency, s_free.consistency);
    assert_eq!(s_lay.image, s_free.image);
    assert_eq!(s_lay.boundary, s_free.boundary);
    assert!(
        s_lay.reflections.unwrap() > s_free.reflections.unwrap(),
        "rug/furniture shielding should improve early-reflection score: lay={:?} free={:?}",
        s_lay.reflections,
        s_free.reflections
    );
}

#[test]
fn panels_treat_reflections_and_rugs_floor_reflections() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    lay.speakers[0].pos.x = 0.2; // close to the side walls: early reflections
    lay.speakers[1].pos.x = 4.3;
    let a = analyze(&lay);
    assert!(a.reflections.iter().all(|r| !r.treated));
    // So close to the wall the reflection is barely weaker than the direct sound, and early.
    let first = a.reflections.iter().min_by(|x, y| x.delay_ms.total_cmp(&y.delay_ms)).unwrap();
    assert!(first.delay_ms < 1.5 && first.level_db > -4.0 && first.level_db < 0.0, "{first:?}");
    assert!((first.delay_ms - first.extra_m / SPEED_OF_SOUND * 1000.0).abs() < 1e-9);
    assert!(a.tips.iter().any(|t| t.text.contains("reflects the") && t.full().contains("BS.1116")));
    for r in a.reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS) {
        let at = if matches!(r.wall, Wall::Left | Wall::Right) { r.y } else { r.x };
        lay.panels.push(Panel { wall: r.wall, at, width: PANEL_WIDTH_M, coord: None });
    }
    let treated = analyze(&lay);
    assert!(treated.reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS).all(|r| r.treated));
    // A panel takes them ≥ 10 dB down: ITU-R BS.1116's criterion is met.
    assert!(treated.reflections.iter().all(|r| r.level_db <= EARLY_REFLECTION_DB), "{:?}", treated.reflections);
    assert!(!treated.tips.iter().any(|t| t.text.contains("reflects the")));
    assert!(treated.tips.iter().any(|t| t.text.contains("≥ 10 dB below the direct sound")));
    assert_eq!(treated.scores.bass, a.scores.bass, "panels don't change the bass score");
    assert_eq!(treated.scores.rough_db, a.scores.rough_db);
    assert_eq!(treated.scores.consistency, a.scores.consistency);
    assert_eq!(treated.scores.image, a.scores.image);
    assert_eq!(treated.scores.boundary, a.scores.boundary);
    assert!(
        treated.scores.reflections.unwrap() > a.scores.reflections.unwrap(),
        "treating side-wall reflections must improve the early-reflection score: before={:?} after={:?}",
        a.scores.reflections,
        treated.scores.reflections
    );
    assert!(treated.scores.overall > a.scores.overall, "treating early reflections must improve overall score");

    // Floor reflections sit between each speaker and the seat, nearer the lower end.
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    let f = analyze(&lay).floor_reflections[0];
    let sp = lay.speakers[0].pos;
    assert!(f.y > sp.y && f.y < lay.seat.y && !f.on_rug);
    let mid = ((sp.x + lay.seat.x) / 2.0, (sp.y + lay.seat.y) / 2.0);
    assert!(((f.x - sp.x).hypot(f.y - sp.y) - (mid.0 - sp.x).hypot(mid.1 - sp.y)).abs() < 0.2);
    lay.objects.push(RoomObject::sized(ObjectKind::Rug, 0.25, f.y - 0.7, 4.0, 1.4));
    let rug = analyze(&lay);
    assert!(rug.floor_reflections.iter().all(|f| f.on_rug));
    assert!(rug.tips.iter().any(|t| t.text.contains("The rug covers")));
    lay.objects[0].y += 1.5;
    assert!(analyze(&lay).tips.iter().any(|t| t.text.contains("off the rug")));
}

#[test]
fn older_files_without_new_fields_still_load() {
    let json = r#"{"room":{"width":3.8,"length":4.3,"height":2.3},"seat":{"x":1.9,"y":3.0,"z":1.1},
        "speakers":[{"role":"Left","pos":{"x":1.0,"y":1.0,"z":1.0}}],"area":1,"crossover_hz":80.0,
        "eq":"None","rt60_s":0.4}"#;
    let lay: Layout = serde_json::from_str(json).unwrap();
    assert_eq!(lay.room.width, 3.8);
    assert!(!lay.seat_pinned && !lay.speakers[0].pinned && !lay.speakers[0].is_tower());
    assert!(lay.objects.is_empty() && lay.panels.is_empty());
    assert_eq!(lay.speakers[0].depth(), MAIN_DEPTH_M);
    // Even a file with only the room keeps the room.
    let lay: Layout = serde_json::from_str(r#"{"room":{"width":5.0,"length":7.0,"height":2.8}}"#).unwrap();
    assert_eq!(lay.room.length, 7.0);
}

#[test]
fn slanted_and_gable_heatmaps_frames_and_headroom() {
    use crate::room::RidgeAxis;
    let cancel = AtomicBool::new(false);

    // 1. Frame rotation preserves ceiling_height_at(p) identically for every ceiling & frame.
    let rooms = [
        RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Back),
        RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Front),
        RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Right),
        RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Left),
        RoomDims::gable(4.5, 6.0, 1.4, 3.4, RidgeAxis::FrontToBack),
        RoomDims::gable(4.5, 6.0, 1.4, 3.4, RidgeAxis::LeftToRight),
    ];
    for r in rooms {
        for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
            let r2 = frame.room_to(r);
            for (x, y) in [(0.7, 1.2), (3.8, 4.9), (2.25, 3.0)] {
                let p2 = frame.point_to(Point3::new(x, y, 1.0), r);
                let h1 = r.ceiling_height_at(x, y);
                let h2 = r2.ceiling_height_at(p2.x, p2.y);
                assert!((h1 - h2).abs() < 1e-9, "{r:?} {frame:?}: {h1} vs {h2}");
            }
        }
    }

    // 2. Separable heatmaps (seat, mirrored speaker, corner diagonal, frequency) agree with analyze()
    //    for slopes along y, slopes along x, and gable roofs.
    for r in [
        RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Back),
        RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Right),
        RoomDims::gable(4.5, 6.0, 1.6, 3.4, RidgeAxis::FrontToBack),
    ] {
        let mut lay = Layout::preset(r, LayoutPreset::StereoSub);
        lay.auto_align_subs = false;
        let a = analyze(&lay);
        assert_eq!(a.modes.len(), 8);
        assert!(a.modes.iter().all(|m| (0.0..=1.0).contains(&m.at_seat) && m.t60_s > 0.1));

        let seat_map = heatmap(&lay, MapKind::Seat, 3.0, &cancel).unwrap();
        let mut at = lay.clone();
        (at.seat.x, at.seat.y) = seat_map.best.unwrap();
        assert!(
            (value_at_best(&seat_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
            "seat map mismatch for {r:?}"
        );

        let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 3.0, &cancel).unwrap();
        let (bx, by) = sp_map.best.unwrap();
        let mut at = lay.clone();
        at.speakers[0].pos = Point3::new(bx, by, at.speakers[0].pos.z);
        at.speakers[1].pos = lay.mirror_point(at.speakers[0].pos);
        assert!(
            (value_at_best(&sp_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
            "speaker map mismatch for {r:?}"
        );

        // Corner diagonal speaker map on slanted ceiling.
        let diag = lay.arrange(Anchor::FrontLeft);
        let d_map = heatmap(&diag, MapKind::Speaker { index: 0, mirror: true }, 3.0, &cancel).unwrap();
        if let Some((dx, dy)) = d_map.best {
            let mut at = diag.clone();
            at.speakers[0].pos = Point3::new(dx, dy, at.speakers[0].pos.z);
            at.speakers[1].pos = diag.mirror_point(at.speakers[0].pos);
            assert!(
                (value_at_best(&d_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                "diagonal speaker map mismatch for {r:?}"
            );
        }

        let freq_map = heatmap(&lay, MapKind::Frequency { hz: 55.0 }, 3.0, &cancel).unwrap();
        assert!(freq_map.values.iter().all(|v| v.is_finite()));
    }

    // 3. Low attic eave: MapMask and optimize() keep seat & speakers under the ceiling.
    let attic = RoomDims::slanted(4.5, 6.0, 0.7, 3.2, SlopeWall::Back);
    let mut lay = Layout::preset(attic, LayoutPreset::Stereo);
    lay.seat = Point3::new(2.25, 4.0, 1.1);
    lay.speakers[0].pos = Point3::new(1.2, 2.2, 1.0);
    lay.speakers[1].pos = Point3::new(3.3, 2.2, 1.0);
    let mask = MapMask::new(&lay, MapKind::Seat).unwrap();
    // At y = 0.5 m, ceiling is ~0.91 m < seat.z (1.1 m) -> disallowed.
    assert!(mask.margin(2.25, 0.5) < 0.0);
    // At y = 4.0 m, ceiling is ~2.37 m -> allowed.
    assert!(mask.margin(2.25, 4.0) > 0.0);

    let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
    assert!(attic.fits_under_ceiling(opt.seat.x, opt.seat.y, opt.seat.z, 0.05));
    for sp in &opt.speakers {
        assert!(attic.fits_under_ceiling(sp.pos.x, sp.pos.y, sp.pos.z, 0.05));
    }
}

#[test]
fn l_shape_u_shape_and_double_gable_planner_heatmaps_and_optimize() {
    use crate::room::{CutoutCorner, Footprint, SlopeWall};
    let cancel = AtomicBool::new(false);

    let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::BackRight,
        cut_width: 2.0,
        cut_length: 2.5,
    });
    let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
        side: SlopeWall::Back,
        notch_width: 2.0,
        notch_depth: 2.0,
        notch_offset: 0.0,
    });
    let attic = RoomDims::double_gable(5.0, 6.0, 1.3, 3.0, 1.2);
    let combo = attic.with_footprint(l_room.footprint);
    // Bays: an angled one off the back of a plain room, one off the left of the U room (with
    // an offset), and a box bay off the front of the L room.
    let bay_room = RoomDims::new(5.0, 6.6, 2.6).with_bay(Some(crate::room::Bay::new(SlopeWall::Back)));
    let u_bay = RoomDims::new(6.6, 5.0, 2.6)
        .with_footprint(u_room.footprint)
        .with_bay(Some(crate::room::Bay { offset: 0.8, ..crate::room::Bay::new(SlopeWall::Left) }));
    let l_bay = RoomDims::new(5.0, 6.5, 2.6).with_footprint(l_room.footprint).with_bay(Some(crate::room::Bay {
        front: 2.0,
        opening: 2.0,
        depth: 0.5,
        ..crate::room::Bay::new(SlopeWall::Front)
    }));
    for r in [bay_room, u_bay, l_bay] {
        assert!(r.is_valid(), "{r:?}");
    }

    // 1. Frame rotations preserve contains_xy and ceiling_height_at for L, U, DoubleGable and bays.
    for r in [l_room, u_room, attic, combo, bay_room, u_bay, l_bay] {
        for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
            let r2 = frame.room_to(r);
            for (x, y) in
                [(0.9, 1.1), (4.2, 1.2), (1.1, 4.3), (3.8, 4.4), (2.5, 6.4), (0.4, 6.4), (0.3, 2.9), (2.5, 0.25)]
            {
                let p2 = frame.point_to(Point3::new(x, y, 1.0), r);
                assert_eq!(r.contains_xy(x, y), r2.contains_xy(p2.x, p2.y), "{r:?} {frame:?}");
                assert!((r.ceiling_height_at(x, y) - r2.ceiling_height_at(p2.x, p2.y)).abs() < 1e-9, "{r:?} {frame:?}");
            }
        }
    }

    // 2. Heatmaps agree with analyze() at best, mask cutouts to NaN, and optimize() stays inside room.
    for r in [l_room, u_room, attic, combo, bay_room, u_bay, l_bay] {
        let mut lay = Layout::preset(r, LayoutPreset::StereoSub);
        lay.auto_align_subs = false;
        assert!(r.contains_xy(lay.seat.x, lay.seat.y));
        for sp in &lay.speakers {
            assert!(r.contains_xy(sp.pos.x, sp.pos.y));
        }
        let a = analyze(&lay);
        assert_eq!(a.modes.len(), 8);
        assert!(a.scores.overall.is_finite());

        let seat_map = heatmap(&lay, MapKind::Seat, 2.5, &cancel).unwrap();
        let (bx, by) = seat_map.best.unwrap();
        assert!(r.contains_xy(bx, by), "best seat outside room for {r:?}");
        let mut at = lay.clone();
        (at.seat.x, at.seat.y) = (bx, by);
        assert!(
            (value_at_best(&seat_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
            "seat map mismatch for {r:?}"
        );

        let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 2.5, &cancel).unwrap();
        if let Some((sx, sy)) = sp_map.best {
            assert!(r.contains_xy(sx, sy), "best speaker outside room for {r:?}");
            let mut at = lay.clone();
            at.speakers[0].pos = Point3::new(sx, sy, at.speakers[0].pos.z);
            at.speakers[1].pos = lay.mirror_point(at.speakers[0].pos);
            assert!(
                (value_at_best(&sp_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                "speaker map mismatch for {r:?}"
            );
        }

        let freq_map = heatmap(&lay, MapKind::Frequency { hz: 55.0 }, 2.5, &cancel).unwrap();
        assert!(freq_map.values.iter().any(|v| v.is_finite()));
        if !r.is_rectangular() {
            assert!(freq_map.values.iter().any(|v| v.is_nan()), "cutout must be NaN in freq map");
        }

        let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        assert!(r.contains_xy(opt.seat.x, opt.seat.y), "opt seat outside {r:?}");
        assert!(r.fits_under_ceiling(opt.seat.x, opt.seat.y, opt.seat.z, 0.05));
        for sp in &opt.speakers {
            assert!(r.contains_xy(sp.pos.x, sp.pos.y), "opt speaker outside {r:?}");
            assert!(r.fits_under_ceiling(sp.pos.x, sp.pos.y, sp.pos.z, 0.05));
        }
    }
}

#[test]
fn turning_a_room_keeps_a_bay_beside_a_centred_notch_on_its_stretch() {
    use crate::room::{Bay, Footprint, SlopeWall};
    // The default back bay is centred on a centred notch, so it overlaps neither stretch of
    // back wall beside it; the turned rooms must put it on the same one.
    for wall in SlopeWall::ALL {
        let notch = Footprint::UShape { side: wall, notch_width: 2.4, notch_depth: 1.5, notch_offset: 0.0 };
        let [w, l] = crate::room::bay_xy(wall, 6.6, 7.2);
        let r = RoomDims::new(w, l, 2.6).with_footprint(notch).with_bay(Some(Bay::new(wall)));
        for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
            let r2 = frame.room_to(r);
            let mut mismatches = 0;
            for i in 0..(w * 10.0).round() as usize {
                for j in 0..(l * 10.0).round() as usize {
                    let (x, y) = (0.1 * i as f64 + 0.05, 0.1 * j as f64 + 0.05);
                    let p2 = frame.point_to(Point3::new(x, y, 1.0), r);
                    if r.contains_xy(x, y) != r2.contains_xy(p2.x, p2.y) {
                        mismatches += 1;
                    }
                    assert!((r.ceiling_height_at(x, y) - r2.ceiling_height_at(p2.x, p2.y)).abs() < 1e-9);
                }
            }
            assert_eq!(mismatches, 0, "{wall:?} {frame:?}");
            // The turned room's stored bay already fits, so normalizing it moves nothing.
            let (b, b2) = (r2.bay.unwrap(), r2.normalized().bay.unwrap());
            assert!((b.offset - b2.offset).abs() < 1e-9 && b.opening == b2.opening, "{wall:?} {frame:?}");
        }
    }
}

#[test]
fn occluded_speaker_behind_notch_collapses_stereo_image_and_guides_seat_into_sight() {
    use crate::room::{Footprint, SlopeWall};
    let cancel = AtomicBool::new(false);

    // U-shaped room with a deep front-wall notch; Left sits behind the notch wall while Right
    // is in full view, with equal distances and ~65° stereo angle.
    let room = RoomDims::new(3.8, 3.8, 2.5).with_footprint(Footprint::UShape {
        side: SlopeWall::Front,
        notch_width: 1.35,
        notch_depth: 1.4,
        notch_offset: 0.0,
    });
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    lay.area = 0;
    lay.seat = Point3::new(0.45, 1.9, 1.1);
    lay.speakers[0].pos = Point3::new(3.2, 0.25, 1.0);
    lay.speakers[0].pinned = true;
    lay.speakers[1].pos = Point3::new(3.2, 3.55, 1.0);
    lay.speakers[1].pinned = true;

    assert!(room.segment_blocked_2d(lay.seat.x, lay.seat.y, lay.speakers[0].pos.x, lay.speakers[0].pos.y));
    assert!(!room.segment_blocked_2d(lay.seat.x, lay.seat.y, lay.speakers[1].pos.x, lay.speakers[1].pos.y));

    let a = analyze(&lay);
    assert_eq!(a.occluded.len(), 1);
    assert_eq!(a.occluded[0].speaker, 0);
    assert_eq!(a.occluded[0].by_object, None);
    assert_eq!(a.scores.image, Some(0.0), "wall-occluded Left speaker must collapse stereo image");
    assert!(a.scores.overall < 15.0, "occluded placement must score low, got {}", a.scores.overall);
    assert!(
        a.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("blocked by a wall")),
        "tips should warn about wall occlusion: {:?}",
        a.tips
    );
    assert!(
        !a.tips.iter().any(|t| t.text.contains("Stereo triangle on target")),
        "must not praise stereo triangle when a speaker is occluded: {:?}",
        a.tips
    );
    assert_eq!(a.floor_reflections.len(), 1);
    assert_eq!(a.floor_reflections[0].speaker, 1, "wall-blocked speaker has no valid floor reflection");

    // Seat heatmap moves the best spot out of the notch shadow into line of sight of both speakers,
    // and matches analyze() at the best cell.
    let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
    let (bx, by) = seat_map.best.unwrap();
    assert!(!room.segment_blocked_2d(bx, by, lay.speakers[0].pos.x, lay.speakers[0].pos.y));
    assert!(!room.segment_blocked_2d(bx, by, lay.speakers[1].pos.x, lay.speakers[1].pos.y));
    let mut at = lay.clone();
    (at.seat.x, at.seat.y) = (bx, by);
    let at_analysis = analyze(&at);
    assert!((value_at_best(&seat_map, room) - at_analysis.scores.overall / 100.0).abs() < 1e-5);
    assert!(at_analysis.scores.overall > a.scores.overall);

    // Auto-place (seat free, speakers pinned) moves the seat into clear view of both speakers.
    let opt = optimize(&lay, OptimizeWhat { seat: true, mains: false, subs: false }, &cancel).unwrap();
    assert!(!room.segment_blocked_2d(opt.seat.x, opt.seat.y, opt.speakers[0].pos.x, opt.speakers[0].pos.y));
    assert!(!room.segment_blocked_2d(opt.seat.x, opt.seat.y, opt.speakers[1].pos.x, opt.speakers[1].pos.y));
    assert!(analyze(&opt).scores.overall > a.scores.overall);

    // Tall furniture blocking direct line of sight also collapses stereo image and agrees with heatmap.
    let mut furn = Layout::preset(living_room(), LayoutPreset::Stereo);
    let l = furn.speakers[0].pos;
    let s = furn.seat;
    let mut cab = RoomObject::new(ObjectKind::Cabinet, 0.5 * (l.x + s.x), 0.5 * (l.y + s.y));
    cab.h = 1.8;
    furn.objects.push(cab);
    let af = analyze(&furn);
    assert_eq!(af.occluded.len(), 1);
    assert_eq!(af.occluded[0].speaker, 0);
    assert_eq!(af.occluded[0].by_object, Some(0));
    assert!(af.scores.image.unwrap() < 5.0, "tall cabinet blocking L should collapse image: {:?}", af.scores.image);
    assert!(af.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("cabinet")));
    let fm = heatmap(&furn, MapKind::Seat, 4.0, &cancel).unwrap();
    let (fbx, fby) = fm.best.unwrap();
    let mut fat = furn.clone();
    (fat.seat.x, fat.seat.y) = (fbx, fby);
    assert!((value_at_best(&fm, furn.room) - analyze(&fat).scores.overall / 100.0).abs() < 1e-5);
}

#[test]
fn coherent_crossover_sub_hp_alignment_and_crossover_gated_sbir() {
    // 1. Coherent pressure sum across LR4 crossover is level-matched for 2.1 and 5.1, and
    //    subwoofer 22 Hz HPF rolls off sub-20 Hz energy cleanly.
    for (n_mains, n_subs) in [(2usize, 1usize), (5, 1), (2, 2)] {
        let (gm_lo, gs_lo) = source_factors_at(45.0, n_mains, n_subs, 80.0, 0.0);
        let (gm_xo, gs_xo) = source_factors_at(80.0, n_mains, n_subs, 80.0, 0.0);
        let (gm_hi, gs_hi) = source_factors_at(160.0, n_mains, n_subs, 80.0, 0.0);
        let sum_lo = (gm_lo * n_mains as f64 + gs_lo * n_subs as f64).norm();
        let sum_xo = (gm_xo * n_mains as f64 + gs_xo * n_subs as f64).norm();
        let sum_hi = (gm_hi * n_mains as f64 + gs_hi * n_subs as f64).norm();
        assert!(
            (sum_hi - sum_lo).abs() < 0.08 && (sum_xo - sum_hi).abs() < 0.08,
            "{n_mains}.{n_subs} crossover sum should stay flat: lo={sum_lo:.3}, xo={sum_xo:.3}, hi={sum_hi:.3}"
        );
        let (_, gs_sub20) = source_factors_at(12.0, n_mains, n_subs, 80.0, 0.0);
        assert!(
            (gs_sub20 * n_subs as f64).norm() < 0.35,
            "{n_mains}.{n_subs} sub HPF must roll off 12 Hz: {}",
            (gs_sub20 * n_subs as f64).norm()
        );
    }

    // 2. Sub-to-mains time alignment in Seat and Speaker heatmaps matches analyze() for both
    //    sub-closer (dt > 0) and sub-farther (dt < 0) geometries, including non-separable rooms.
    let cancel = AtomicBool::new(false);
    let l_room = RoomDims::new(5.5, 4.5, 2.5).with_footprint(crate::room::Footprint::LShape {
        corner: crate::room::CutoutCorner::BackRight,
        cut_width: 2.0,
        cut_length: 2.0,
    });
    for (label, room) in [("rect", living_room()), ("l_shape", l_room)] {
        let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
        lay.auto_align_subs = false;
        // Place sub at the rear wall (opposite side of seat from front L/R) so align_dt != 0.
        let sub_idx = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
        lay.speakers[sub_idx].pos = room.clamp(Point3::new(0.5, room.length - 0.4, 0.25), 0.2);

        let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
        let (bx, by) = seat_map.best.unwrap();
        let mut at_seat = lay.clone();
        (at_seat.seat.x, at_seat.seat.y) = (bx, by);
        assert!(
            (value_at_best(&seat_map, room) - analyze(&at_seat).scores.overall / 100.0).abs() < 1e-5,
            "{label} 2.1 Seat heatmap must match analyze() with sub_align_dt"
        );

        let sub_map = heatmap(&lay, MapKind::Speaker { index: sub_idx, mirror: false }, 4.0, &cancel).unwrap();
        let (sx, sy) = sub_map.best.unwrap();
        let mut at_sub = lay.clone();
        (at_sub.speakers[sub_idx].pos.x, at_sub.speakers[sub_idx].pos.y) = (sx, sy);
        assert!(
            (value_at_best(&sub_map, room) - analyze(&at_sub).scores.overall / 100.0).abs() < 1e-5,
            "{label} 2.1 Sub heatmap must match analyze() with sub_align_dt"
        );

        let main_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
        let (mx, my) = main_map.best.unwrap();
        let mut at_main = lay.clone();
        let p_mir = reflect(lay.seat, lay.mirror_axis(), Point3::new(mx, my, lay.speakers[1].pos.z));
        (at_main.speakers[0].pos.x, at_main.speakers[0].pos.y) = (mx, my);
        (at_main.speakers[1].pos.x, at_main.speakers[1].pos.y) = (p_mir.x, p_mir.y);
        assert!(
            (value_at_best(&main_map, room) - analyze(&at_main).scores.overall / 100.0).abs() < 1e-5,
            "{label} 2.1 mirrored Main heatmap must match analyze() with sub_align_dt"
        );
    }

    // 3. Crossover-gated SBIR: a speaker 2.0 m from three perpendicular surfaces has a deep
    //    Waterhouse/Allison dip around ~61 Hz (`4.493 c / (4π d)`). With a 100 Hz sub crossover
    //    (`b_lo = 75 Hz`) that sub-crossover dip is gated out, yielding much higher boundary quality.
    let bp_full = boundary_power_from(2.0, 2.0, 2.0, BOUNDARY_LO_HZ);
    let bp_xover = boundary_power_from(2.0, 2.0, 2.0, 75.0);
    assert!(bp_full.dip_hz < 70.0 && bp_full.dip_db < -6.0, "expected ~61 Hz Allison dip: {bp_full:?}");
    assert!(
        bp_xover.quality > bp_full.quality + 0.15,
        "crossover-gated SBIR (75 Hz) should ignore 61 Hz Allison dip: full={bp_full:?}, xover={bp_xover:?}"
    );
}

#[test]
fn surround51_bass_matches_stereo_sub_without_surround_comb_filtering() {
    let room = living_room();
    let lay21 = Layout::preset(room, LayoutPreset::StereoSub);
    let lay51 = Layout::preset(room, LayoutPreset::Surround51);
    let a21 = analyze(&lay21);
    let a51 = analyze(&lay51);

    // Front L/R + Sub are in identical positions in StereoSub and Surround51, so coherent
    // bass curve, bass score, and subwoofer time-of-flight alignment must match identically.
    assert!(
        (a51.scores.bass - a21.scores.bass).abs() < 1e-9,
        "5.1 bass={} vs 2.1 bass={}",
        a51.scores.bass,
        a21.scores.bass
    );
    assert!(
        (sub_align_dt(room, lay51.seat, &lay51.speakers) - sub_align_dt(room, lay21.seat, &lay21.speakers)).abs()
            < 1e-12
    );
    for (p51, p21) in a51.curve.iter().zip(&a21.curve) {
        assert!((p51.1 - p21.1).abs() < 1e-9, "curve mismatch at {} Hz: {} vs {}", p51.0, p51.1, p21.1);
    }

    // Verify Seat and Speaker heatmaps (including Surround and Center) still match analyze()
    // on both separable and non-separable rooms.
    let cancel = AtomicBool::new(false);
    let l_room = RoomDims::new(5.5, 5.0, 2.5).with_footprint(crate::room::Footprint::LShape {
        corner: crate::room::CutoutCorner::BackRight,
        cut_width: 2.0,
        cut_length: 2.0,
    });
    for (label, r) in [("rect", room), ("l_shape", l_room)] {
        let mut l51 = Layout::preset(r, LayoutPreset::Surround51);
        l51.auto_align_subs = false;
        let sm = heatmap(&l51, MapKind::Seat, 3.0, &cancel).unwrap();
        let (bx, by) = sm.best.unwrap();
        let mut at = l51.clone();
        (at.seat.x, at.seat.y) = (bx, by);
        assert!((value_at_best(&sm, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5, "{label} 5.1 Seat");

        for (idx, mirror) in [(0, true), (2, false), (3, false), (4, true)] {
            let spm = heatmap(&l51, MapKind::Speaker { index: idx, mirror }, 3.0, &cancel).unwrap();
            let (sx, sy) = spm.best.unwrap();
            let mut at_sp = l51.clone();
            (at_sp.speakers[idx].pos.x, at_sp.speakers[idx].pos.y) = (sx, sy);
            if mirror {
                if let Some(p) = l51.mirror_of(idx) {
                    let pm = reflect(l51.seat, l51.mirror_axis(), Point3::new(sx, sy, l51.speakers[p].pos.z));
                    (at_sp.speakers[p].pos.x, at_sp.speakers[p].pos.y) = (pm.x, pm.y);
                }
            }
            assert!(
                (value_at_best(&spm, r) - analyze(&at_sp).scores.overall / 100.0).abs() < 1e-5,
                "{label} 5.1 Speaker idx={idx} mirror={mirror}"
            );
        }
    }
}

#[test]
fn side_wall_reflections_respect_low_eaves_and_furniture_occlusion() {
    // Low-eave gable roof (0.6 m side walls, 3.0 m center ridge): tweeters & ears at 1.0 m
    // sit above the 0.6 m knee-wall height, so there is no vertical side wall at bounce.z!
    let attic = RoomDims::gable(5.0, 6.0, 0.6, 3.0, crate::room::RidgeAxis::FrontToBack);
    let mut lay = Layout::preset(attic, LayoutPreset::Stereo);
    lay.seat = Point3::new(2.5, 3.7, 1.05);
    lay.speakers[0].pos = Point3::new(1.5, 1.0, 1.0);
    lay.speakers[1].pos = Point3::new(3.5, 1.0, 1.0);
    let a = analyze(&lay);
    assert!(
        a.reflections.is_empty(),
        "low 0.6 m eave walls must not report phantom vertical side-wall reflections at z~1 m: {:?}",
        a.reflections
    );

    // In a flat-ceiling room, placing a tall cabinet directly across the left speaker's
    // left-wall reflection leg suppresses that reflection.
    let mut flat = Layout::preset(living_room(), LayoutPreset::Stereo);
    let a_clear = analyze(&flat);
    let left_refl = *a_clear
        .reflections
        .iter()
        .find(|r| r.speaker == 0 && r.wall == Wall::Left)
        .expect("clear room has left-wall reflection");
    // Place a tall cabinet midway between speaker 0 and its left-wall bounce point.
    let mx = 0.5 * (flat.speakers[0].pos.x + left_refl.x);
    let my = 0.5 * (flat.speakers[0].pos.y + left_refl.y);
    flat.objects.push(RoomObject { h: 1.8, ..RoomObject::sized(ObjectKind::Cabinet, mx - 0.2, my - 0.2, 0.4, 0.4) });
    let a_blocked = analyze(&flat);
    assert!(
        !a_blocked.reflections.iter().any(|r| r.speaker == 0 && r.wall == Wall::Left),
        "cabinet across reflection leg must suppress left-wall reflection"
    );
}

#[test]
fn arrange_respects_cutouts_mid_length_follows_facing_and_cabinet_checks_rear_roof() {
    // 1. Layout::arrange keeps seat and L/R speakers inside L-shape and U-shape rooms for all 8 anchors.
    let l_room = RoomDims::new(6.0, 6.0, 2.6).with_footprint(crate::room::Footprint::LShape {
        corner: crate::room::CutoutCorner::BackRight,
        cut_width: 2.5,
        cut_length: 2.5,
    });
    let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(crate::room::Footprint::UShape {
        side: crate::room::SlopeWall::Front,
        notch_width: 2.0,
        notch_depth: 1.8,
        notch_offset: 0.0,
    });
    for room in [l_room, u_room] {
        let base = Layout::preset(room, LayoutPreset::Stereo);
        for anchor in Anchor::ALL {
            let arr = base.arrange(anchor);
            assert!(room.contains_xy(arr.seat.x, arr.seat.y), "{anchor:?} seat outside room");
            for sp in &arr.speakers {
                assert!(room.contains_xy(sp.pos.x, sp.pos.y), "{anchor:?} speaker outside room");
                assert!(
                    !room.segment_blocked_2d(sp.pos.x, sp.pos.y, arr.seat.x, arr.seat.y),
                    "{anchor:?} speaker blocked by cutout wall"
                );
            }
        }
    }

    // 2. Mid-length 50% warning follows listener facing axis (does not falsely trigger on the
    //    lateral symmetry line when facing LeftWall).
    let base = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
    let mut left_ok = base.arrange(Anchor::LeftWall);
    // Seat is at y = 3.0 (exact 50% of room.length, lateral center!) and x = 62% of width.
    assert!((left_ok.seat.y / left_ok.room.length - 0.5).abs() < 1e-6);
    let a_ok = analyze(&left_ok);
    assert!(
        !a_ok.tips.iter().any(|t| t.text.contains("middle of the room")),
        "symmetric seat facing LeftWall must not trigger mid-length warning: {:?}",
        a_ok.tips
    );
    // Move seat to x = 50% of width (mid-width along facing axis) -> triggers warning (if bass < 75).
    left_ok.seat.x = 0.5 * left_ok.room.width;
    let a_mid = analyze(&left_ok);
    if a_mid.scores.bass < 75.0 {
        assert!(
            a_mid.tips.iter().any(|t| t.text.contains("middle of the room's width")),
            "seat at 50% width facing LeftWall should warn about room's width: {:?}",
            a_mid.tips
        );
    }

    // 3. Cabinet roof clearance rejects a deep floorstander whose front baffle clears a sloped
    //    eave but whose rear top edge (`sp.depth()` closer to the wall) pokes above the roof.
    let sloped = RoomDims::slanted(4.5, 6.0, 0.7, 3.2, crate::room::SlopeWall::Back);
    // Slope along y is (3.2 - 0.7) / 6.0 = 0.4167 m/m. At y = 1.1 m, h = 0.7 + 0.458 = 1.158 m
    // (clears 1.05 m tweeter at front), but rear of a 0.35 m tower is at y = 0.75 m where
    // h = 1.0125 m < 1.05 + 0.02 m!
    let mut lay = Layout::preset(sloped, LayoutPreset::Stereo);
    lay.seat = Point3::new(2.25, 4.0, 1.1);
    lay.speakers[0].kind = SpeakerKind::Tower;
    lay.speakers[0].cabinet_m = 0.35;
    lay.speakers[0].pos = Point3::new(1.5, 1.1, 1.05);
    assert!(
        !cabinet_fits(sloped, lay.seat, &lay.speakers[0]),
        "rear of deep tower pokes through sloped roof and must fail cabinet_fits"
    );
    let fitted = fit_cabinet(sloped, lay.seat, &lay.speakers[0]);
    let mut sp_fitted = lay.speakers[0];
    sp_fitted.pos = fitted;
    assert!(cabinet_fits(sloped, lay.seat, &sp_fitted), "fit_cabinet must restore roof clearance");
    let mask = MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap();
    assert!(mask.margin(1.5, 1.1) < 0.0, "MapMask must also exclude rear-clipped roof spot");
}

#[test]
fn disabled_furniture_is_ignored_by_placement_acoustics_and_los() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    let base_analysis = analyze(&lay);
    let cancel = AtomicBool::new(false);
    let base_ac = crate::acoustics::simulate(&lay, &crate::acoustics::SimOptions::default(), &cancel).unwrap();

    // Put a tall cabinet directly between Left speaker and seat, and a bed under the seat.
    let l = lay.speakers[0].pos;
    let s = lay.seat;
    let mut cab = RoomObject::new(ObjectKind::Cabinet, 0.5 * (l.x + s.x), 0.5 * (l.y + s.y));
    cab.h = 2.0;
    let bed = RoomObject::new(ObjectKind::Bed, s.x, s.y);
    lay.objects.push(cab);
    lay.objects.push(bed);

    assert!(blocked_by_objects(&lay), "active furniture must block placement");
    let blocked_analysis = analyze(&lay);
    assert!(!blocked_analysis.occluded.is_empty(), "active tall cabinet must occlude Left speaker");
    let active_mask = MapMask::new(&lay, MapKind::Seat).unwrap();
    assert!(active_mask.margin(s.x, s.y) < 0.0, "active bed must mask seat spot");

    // Disable both objects: analysis, MapMask, blocked_by_objects, and 3D acoustics should match bare room.
    for o in &mut lay.objects {
        o.disabled = true;
    }
    assert!(!blocked_by_objects(&lay), "disabled furniture must not block Auto-place");
    let disabled_analysis = analyze(&lay);
    assert!(disabled_analysis.occluded.is_empty(), "disabled cabinet must not occlude");
    assert!((disabled_analysis.scores.overall - base_analysis.scores.overall).abs() < 1e-9);
    let disabled_mask = MapMask::new(&lay, MapKind::Seat).unwrap();
    assert!(disabled_mask.margin(s.x, s.y) >= 0.0, "disabled bed must allow seat spot on map");

    let disabled_ac = crate::acoustics::simulate(&lay, &crate::acoustics::SimOptions::default(), &cancel).unwrap();
    assert!((disabled_ac.rt_mid() - base_ac.rt_mid()).abs() < 1e-6);
}

#[test]
fn bass_rating_follows_user_preference_curve() {
    let mut lay_flat = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay_flat.bass_shelf_db = 0.0;
    let a0 = analyze(&lay_flat);

    let mut lay_warm = lay_flat.clone();
    lay_warm.bass_shelf_db = 8.0;
    let a8 = analyze(&lay_warm);

    assert_eq!(a0.target_curve.len(), a0.curve.len());
    assert_eq!(a8.target_curve.len(), a8.curve.len());
    // Higher bass shelf tilts target curve higher at 30 Hz relative to 200 Hz.
    let t0_30 = a0.target_curve.iter().find(|&&(f, _)| f >= 30.0).unwrap().1;
    let t0_200 = a0.target_curve.iter().rfind(|&&(f, _)| f <= 200.0).unwrap().1;
    let t8_30 = a8.target_curve.iter().find(|&&(f, _)| f >= 30.0).unwrap().1;
    let t8_200 = a8.target_curve.iter().rfind(|&&(f, _)| f <= 200.0).unwrap().1;
    assert!((t8_30 - t8_200) > (t0_30 - t0_200) + 4.0);
    // Changing preference curve changes the bass rating.
    assert!((a0.scores.rough_db - a8.scores.rough_db).abs() > 0.1);
}

#[test]
fn planner_bass_breakdown_matches_analyze_and_separates_towers_and_subs() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoTwoSubs);
    for sp in &mut lay.speakers {
        if !sp.role.is_sub() {
            sp.kind = SpeakerKind::Tower;
        }
    }
    let a = analyze(&lay);
    let ctx = PlannerBassContext::new(&lay).unwrap();
    let bd = ctx.evaluate(&[], None);

    assert_eq!(bd.components.len(), 4);
    assert_eq!(bd.components[0].label, "Left tower");
    assert_eq!(bd.components[1].label, "Right tower");
    assert_eq!(bd.components[2].label, "Sub 1");
    assert_eq!(bd.components[3].label, "Sub 2");
    assert!((bd.roughness_db - a.scores.rough_db).abs() < 1e-9);
    for ((&(_, expected), &got), &base) in a.curve.iter().zip(&bd.coherent_sum_db).zip(&bd.baseline_sum_db) {
        assert!((expected - got).abs() < 1e-9, "sum mismatch: expected {expected}, got {got}");
        assert!((expected - base).abs() < 1e-9);
    }

    // Muting one sub updates coherent_sum_db to match compare_sum_db of that sub.
    let mut ovs = vec![crate::bass_breakdown::ComponentOverride::default(); 4];
    ovs[3].enabled = false;
    let muted = ctx.evaluate(&ovs, None);
    assert_eq!(muted.active_count, 3);
    for (&a_v, &b_v) in muted.coherent_sum_db.iter().zip(&bd.components[3].compare_sum_db) {
        assert!((a_v - b_v).abs() < 1e-9);
    }
}

#[test]
fn head_position_allows_desk_below_ears_but_keeps_speakers_and_tall_desks_blocked() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    let s = lay.seat; // z = 1.1 m
    lay.objects.push(RoomObject::new(ObjectKind::Desk, s.x, s.y)); // default h = 0.75 m

    // Default Chair / Sofa mode: desk blocks the seat.
    assert_eq!(lay.seat_style, SeatStyle::Seat);
    assert!(blocked_by_objects(&lay), "chair/sofa must be blocked by desk");
    assert!(MapMask::new(&lay, MapKind::Seat).unwrap().margin(s.x, s.y) < 0.0);

    // Head position mode with ears (1.1 m) above desk top (0.75 m): desk does not block head.
    lay.seat_style = SeatStyle::Head;
    assert!(!blocked_by_objects(&lay), "head above desk top must not be blocked");
    assert!(MapMask::new(&lay, MapKind::Seat).unwrap().margin(s.x, s.y) >= 0.0);

    // Standing desk at or above ear height still blocks the head.
    lay.objects[0].h = 1.2;
    assert!(blocked_by_objects(&lay), "desk taller than ear height must block head");
    assert!(MapMask::new(&lay, MapKind::Seat).unwrap().margin(s.x, s.y) < 0.0);
    lay.objects[0].h = 0.0; // back to default 0.75 m

    // Speakers are still kept off the desk in Head position mode.
    let sp = lay.speakers[0].pos;
    lay.objects.push(RoomObject::new(ObjectKind::Desk, sp.x, sp.y));
    assert!(blocked_by_objects(&lay), "speakers must stay blocked by desk even in head mode");
    assert!(MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap().margin(sp.x, sp.y) < 0.0);
    lay.objects.pop();

    // Other blocking furniture (e.g. a bed) still blocks in Head position mode.
    lay.objects[0] = RoomObject::new(ObjectKind::Bed, s.x, s.y);
    assert!(blocked_by_objects(&lay), "bed must still block in head mode");
    assert!(MapMask::new(&lay, MapKind::Seat).unwrap().margin(s.x, s.y) < 0.0);

    // Serde round-trip and missing-field default compatibility.
    let json = serde_json::to_string(&lay).unwrap();
    let back: Layout = serde_json::from_str(&json).unwrap();
    assert_eq!(back.seat_style, SeatStyle::Head);
    let old_json = json.replace("\"seat_style\":\"Head\",", "");
    let old: Layout = serde_json::from_str(&old_json).unwrap();
    assert_eq!(old.seat_style, SeatStyle::Seat);
}

#[test]
fn room_kernel_cache_hits_on_speaker_and_furniture_moves_and_misses_on_room_or_treatment() {
    let grid = BassGrid::new();
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    let k1 = RoomKernel::for_layout(lay.room, &lay, &grid);

    // Moving seat, speakers, or non-damping furniture reuses the cached kernel.
    lay.seat.y += 0.25;
    lay.speakers[0].pos.x += 0.15;
    lay.objects.push(RoomObject::new(ObjectKind::Sofa, 2.2, 4.0));
    let k2 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(std::sync::Arc::ptr_eq(&k1, &k2), "speaker/seat/sofa moves should reuse RoomKernel");

    // Adding an active bass trap invalidates the cache.
    lay.objects.push(RoomObject::new(ObjectKind::Soffit, 0.2, 0.2));
    let k3 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k1, &k3), "active treatment must rebuild RoomKernel");

    // Changing room width invalidates the cache.
    lay.room.width += 0.2;
    let k4 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k3, &k4), "room resize must rebuild RoomKernel");
}

#[test]
fn room_kernel_cache_follows_the_values_of_the_panel_types_in_use() {
    use crate::panel_type::PanelType;
    let grid = BassGrid::new();
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay.objects.push(RoomObject::new(ObjectKind::Soffit, 0.2, 0.2));
    let used = lay.add_panel_type("Used");
    let spare = lay.add_panel_type("Spare");
    let key = |l: &Layout| kernel_cache_key(l.room, l.rt60_s, &l.objects, &l.panel_types);
    let built_in = key(&lay);
    let k0 = RoomKernel::for_layout(lay.room, &lay, &grid);

    // Giving the trap a type rebuilds the kernel.
    assert!(lay.set_object_panel_type(0, Some(used)));
    let assigned = key(&lay);
    assert!(assigned != built_in);
    let k1 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k0, &k1), "a panel type must rebuild RoomKernel");

    // Renaming it, or editing a type nothing uses, does not: the key is the same. (Other tests
    // share the small cache, so whether that kernel is still in it is not checked.)
    assert!(lay.rename_panel_type(used, "Renamed") && lay.set_panel_type_point(spare, 0, Some(0.3)));
    assert!(key(&lay) == assigned);

    // Changing one of its values does, and so does blanking a value.
    assert!(lay.set_panel_type_point(used, 0, Some(0.3)));
    let edited = key(&lay);
    assert!(edited != assigned);
    let k2 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k1, &k2), "an edited panel type must rebuild RoomKernel");
    assert!(lay.set_panel_type_point(used, 0, None));
    assert!(key(&lay) != edited);
    // A type that stops being usable counts as none.
    lay.panel_types[0] = PanelType { id: used, name: "Broken".into(), alpha: [None; 21], scattering: [None; 6] };
    let broken = key(&lay);
    lay.panel_types.clear();
    assert!(key(&lay) == broken);
}

#[test]
fn room_kernel_cache_follows_the_air_gap_behind_a_panel() {
    let grid = BassGrid::new();
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay.objects.push(RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60));
    let key = |l: &Layout| kernel_cache_key(l.room, l.rt60_s, &l.objects, &l.panel_types);
    let flush = key(&lay);
    let k0 = RoomKernel::for_layout(lay.room, &lay, &grid);

    // Standing the panel off its wall rebuilds the kernel, and so does changing the gap.
    lay.objects[0].air_gap = Some(0.10);
    let spaced = key(&lay);
    assert!(spaced != flush);
    let k1 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k0, &k1), "an air gap must rebuild RoomKernel");
    assert!(k0.model.modes.iter().zip(&k1.model.modes).any(|(a, b)| a.delta != b.delta));
    lay.objects[0].air_gap = Some(0.20);
    assert!(key(&lay) != spaced && key(&lay) != flush);
    let k2 = RoomKernel::for_layout(lay.room, &lay, &grid);
    assert!(!std::sync::Arc::ptr_eq(&k1, &k2));

    // Back to flush: the first key again. (Other tests share the small cache, so whether the
    // first kernel is still in it is not checked.)
    lay.objects[0].air_gap = None;
    assert!(key(&lay) == flush);
}

#[test]
fn a_speaker_keeps_off_the_air_gap_behind_a_panel() {
    let room = living_room();
    let lay = Layout::preset(room, LayoutPreset::Stereo);
    let frame = lay.aim_frame();
    let flush = RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60);
    let spaced = RoomObject { air_gap: Some(0.30), ..flush };
    // A subwoofer 45 cm from the wall beside the panel: clear of the flush panel, not of one
    // whose front face is 40 cm out.
    let mut sub = PlannedSpeaker::new(Role::Sub, Point3::new(0.45, 2.3, 0.3));
    sub.pos.x = 0.10 + 0.5 * sub.depth().max(0.24) + 0.05;
    assert!(speaker_clear_of_objects(room, &[flush], lay.seat, frame, &sub));
    assert!(!speaker_clear_of_objects(room, &[spaced], lay.seat, frame, &sub));
    // The same panel standing free keeps only its own footprint clear.
    let free = RoomObject { x: 2.0, ..spaced };
    sub.pos.x = 2.10 + 0.5 * sub.depth().max(0.24) + 0.05;
    assert!(speaker_clear_of_objects(room, &[free], lay.seat, frame, &sub));
}

#[test]
fn planner_bass_context_manual_tuning_update_matches_fresh_build() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay.auto_align_subs = false;
    lay.auto_crossover = false;
    let mut ctx = PlannerBassContext::new(&lay).unwrap();
    let prev = lay.clone();

    // Update sub gain, delay, phase, crossover frequency, and filter mode.
    for sp in &mut lay.speakers {
        if sp.role.is_sub() {
            sp.sub_tune.gain_db = 3.5;
            sp.sub_tune.delay_ms = 2.25;
            sp.sub_tune.set_phase_deg(135.0);
        }
    }
    lay.crossover_hz = 95.0;
    lay.crossover_mode = crate::sub_config::CrossoverFilterMode::MainsFullRange;

    assert!(ctx.try_update_manual_tuning(&prev, &lay));
    let fresh = PlannerBassContext::new(&lay).unwrap();
    let ovs = vec![crate::bass_breakdown::ComponentOverride::default(); ctx.component_count()];
    let fast_bd = ctx.evaluate(&ovs, None);
    let fresh_bd = fresh.evaluate(&ovs, None);
    assert_eq!(fast_bd.crossover_hz, fresh_bd.crossover_hz);
    assert_eq!(fast_bd.coherent_sum_db.len(), fresh_bd.coherent_sum_db.len());
    for (a, b) in fast_bd.coherent_sum_db.iter().zip(&fresh_bd.coherent_sum_db) {
        assert!((a - b).abs() < 1e-10, "fast {a} vs fresh {b}");
    }
    for (a, b) in fast_bd.power_sum_db.iter().zip(&fresh_bd.power_sum_db) {
        assert!((a - b).abs() < 1e-10, "power fast {a} vs fresh {b}");
    }

    // Moving a speaker must refuse the fast path.
    let mut moved = lay.clone();
    moved.speakers[0].pos.x += 0.2;
    assert!(!ctx.try_update_manual_tuning(&lay, &moved));
}

#[test]
fn analyze_drag_preserves_crossover_hint_when_auto_crossover_is_on() {
    let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    lay.auto_crossover = true;
    lay.crossover_hz = 80.0;
    let dragged = analyze_drag(&lay, Some(100.0));
    assert!((dragged.effective_crossover_hz - 100.0).abs() < 1e-6);
}

#[test]
fn analyze_ready_until_a_new_room_shape_needs_its_modes_solved() {
    use crate::room::{Bay, CutoutCorner, Footprint};
    let mut layout = Layout::preset(RoomDims::new(4.31, 5.27, 2.49), LayoutPreset::StereoSub);
    assert!(analyze_ready(&layout));

    let l_room = RoomDims::new(4.31, 5.27, 2.49).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: 1.37,
        cut_length: 1.83,
    });
    let sloped = RoomDims::slanted(4.31, 5.27, 2.19, 2.93, SlopeWall::Back);
    for room in [l_room, sloped, sloped.with_footprint(l_room.footprint)] {
        layout.room = room;
        assert!(!analyze_ready(&layout), "{room:?}");
        prepare_analyze(&layout);
        assert!(analyze_ready(&layout), "{room:?}");
    }
    layout.rt60_s = 0.7;
    assert!(analyze_ready(&layout));
    layout.room = sloped;
    layout.room.width += 0.01;
    assert!(analyze_ready(&layout));
    layout.room = l_room;
    layout.room.width += 0.01;
    assert!(!analyze_ready(&layout));

    let bay = Bay { depth: 0.55, ..Bay::new(SlopeWall::Back) };
    let bay_box = RoomDims::new(4.31, 5.87, 2.49).with_bay(Some(bay));
    let bay_sloped = RoomDims::slanted(4.31, 5.87, 2.19, 2.93, SlopeWall::Left).with_bay(Some(bay));
    for room in [bay_box, bay_sloped] {
        layout.room = room;
        assert!(!analyze_ready(&layout), "{room:?}");
        prepare_analyze(&layout);
        assert!(analyze_ready(&layout), "{room:?}");
        let deeper = Bay { depth: 0.65, ..bay };
        layout.room = room.with_bay(Some(deeper));
        assert!(!analyze_ready(&layout), "{room:?}");
        let glass_higher = Bay { head_gap: 0.45, ..bay };
        layout.room = room.with_bay(Some(glass_higher));
        assert!(analyze_ready(&layout), "{room:?}");
    }
}

#[test]
fn early_score_uses_panel_types_eff_xo_frame_facing_and_nan_clamp() {
    // 1. Custom reflective PanelType lowers reflection score compared to built-in absorber.
    let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    let bare = analyze(&lay);
    let r = bare.reflections[0];
    let mut panel = match r.wall {
        Wall::Left => RoomObject::sized(ObjectKind::Panel10, r.x, r.y - 0.3, 0.10, 0.60),
        Wall::Right => RoomObject::sized(ObjectKind::Panel10, r.x - 0.10, r.y - 0.3, 0.10, 0.60),
        Wall::Front => RoomObject::sized(ObjectKind::Panel10, r.x - 0.3, r.y, 0.60, 0.10),
        Wall::Back => RoomObject::sized(ObjectKind::Panel10, r.x - 0.3, r.y - 0.10, 0.60, 0.10),
    };
    let tid = lay.add_panel_type("Reflective");
    for i in 0..crate::panel_type::PANEL_TYPE_HZ.len() {
        lay.set_panel_type_point(tid, i, Some(0.05));
    }
    lay.objects.push(panel);
    let built_in_score = analyze(&lay).scores.reflections.unwrap();
    panel.panel_type = Some(tid);
    lay.objects[0] = panel;
    let typed_score = analyze(&lay).scores.reflections.unwrap();
    assert!(typed_score < built_in_score - 0.2, "typed={typed_score}, built_in={built_in_score}");

    // 2. Seat heatmap uses eff_xo (matches analyze at the cell center) when auto_crossover is enabled.
    let mut sub_lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
    sub_lay.auto_align_subs = false;
    sub_lay.auto_crossover = true;
    sub_lay.crossover_hz = 55.0;
    let eff_xo = analyze(&sub_lay).effective_crossover_hz;
    assert!((eff_xo - sub_lay.crossover_hz).abs() > 10.0, "expected auto_crossover to differ from 55 Hz: {eff_xo}");
    let sm = heatmap(&sub_lay, MapKind::Seat, 3.0, &AtomicBool::new(false)).unwrap();
    let ix =
        ((sub_lay.seat.x / sub_lay.room.width * sm.nx as f64).floor() as isize).clamp(0, sm.nx as isize - 1) as usize;
    let iy =
        ((sub_lay.seat.y / sub_lay.room.length * sm.ny as f64).floor() as isize).clamp(0, sm.ny as isize - 1) as usize;
    let cell_val = sm.values[iy * sm.nx + ix];
    let mut at = sub_lay.clone();
    at.auto_crossover = false;
    at.crossover_hz = eff_xo;
    at.seat.x = (ix as f64 + 0.5) * sub_lay.room.width / sm.nx as f64;
    at.seat.y = (iy as f64 + 0.5) * sub_lay.room.length / sm.ny as f64;
    assert!(
        (cell_val - analyze(&at).scores.overall / 100.0).abs() < 1e-4,
        "Seat heatmap ({cell_val}) must match analyze ({}) using eff_xo={eff_xo}",
        analyze(&at).scores.overall / 100.0
    );

    // 3. Frame::layout_to handles facing = 255 without overflow and rotates Left/Right properly.
    let mut f_lay = Layout::preset(living_room(), LayoutPreset::Stereo);
    let mut tv = RoomObject::new(ObjectKind::Tv, 2.0, 2.0);
    tv.facing = 255;
    f_lay.objects.push(tv);
    let rotated = Frame::Left.layout_to(&f_lay);
    assert_eq!(rotated.objects[0].facing, 0);
    assert_eq!(Frame::Right.layout_to(&f_lay).objects[0].facing, 2);

    // 4. RoomDims::clamp handles NaN coordinates cleanly.
    let p = living_room().clamp(Point3::new(f64::NAN, f64::INFINITY, f64::NEG_INFINITY), 0.05);
    assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
}
