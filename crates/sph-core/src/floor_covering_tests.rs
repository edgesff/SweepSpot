use super::*;
use crate::acoustics::{
    describe_surface, object_absorption, object_absorption_in, object_absorption_on, simulate, Acoustics, Scene,
    SimOptions, Surface,
};
use crate::planner::{analyze, LayoutPreset, Liveliness, ObjectKind, RoomObject};
use crate::room::{Bay, CutoutCorner, Footprint, RoomDims, SlopeWall};
use std::sync::atomic::AtomicBool;

/// The floor values of each covering, worked out by hand: per band the larger of the hard
/// floor's and the carpet's.
const EXPECTED: [(FloorCovering, &str, Bands); 4] = [
    (FloorCovering::Hard, "Floor", [0.10, 0.08, 0.07, 0.06, 0.06, 0.07]),
    (FloorCovering::ThinCarpet, "Thin carpet", [0.10, 0.08, 0.08, 0.20, 0.35, 0.40]),
    (FloorCovering::Carpet, "Carpet", [0.10, 0.08, 0.21, 0.26, 0.27, 0.37]),
    (FloorCovering::CarpetOnUnderlay, "Carpet on underlay", [0.10, 0.08, 0.30, 0.60, 0.75, 0.80]),
];

fn room() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

/// An L-shaped room with a box bay off its front wall: 5.0 × 6.0 m less a 2.0 × 2.5 m corner,
/// plus a 2.0 × 0.5 m bay (the 6.5 m length includes it), 26 m² of floor.
fn l_room_with_bay() -> RoomDims {
    RoomDims::new(5.0, 6.5, 2.6)
        .with_footprint(Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2.0, cut_length: 2.5 })
        .with_bay(Some(Bay { front: 2.0, opening: 2.0, depth: 0.5, ..Bay::new(SlopeWall::Front) }))
}

/// A bare stereo room with the floor covering `covering`.
fn layout_in(room: RoomDims, covering: FloorCovering) -> Layout {
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    lay.rt60_s = Liveliness::Bare.rt60_s();
    lay.floor_covering = covering;
    lay
}

fn layout_with(covering: FloorCovering) -> Layout {
    layout_in(room(), covering)
}

fn run(lay: &Layout) -> Acoustics {
    simulate(lay, &SimOptions { rays: 3000, ..SimOptions::default() }, &AtomicBool::new(false)).unwrap()
}

fn row<'a>(parts: &'a [(String, Bands)], name: &str) -> Option<&'a Bands> {
    parts.iter().find(|(n, _)| n == name).map(|(_, a)| a)
}

#[test]
fn a_layout_saved_before_floor_coverings_loads_as_hard_and_saves_unchanged() {
    // A layout as it was saved before: no key for the floor covering.
    let old = r#"{"room":{"width":4.5,"length":6.0,"height":2.6,"ceiling":{"kind":"Flat"},"footprint":{"kind":"Rectangle"},"extra_notches":[null,null,null,null],"bay":null,"extra_bays":[null,null,null,null]},"seat":{"x":2.25,"y":3.7,"z":1.1},"seat_pinned":false,"seat_style":"Seat","speakers":[{"role":"Left","pos":{"x":1.125,"y":0.8,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"disabled":false,"toe_deg":null,"sub_facing":null},{"role":"Right","pos":{"x":3.375,"y":0.8,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"disabled":false,"toe_deg":null,"sub_facing":null}],"area":1,"seat_weights":[1.0,1.0,1.0,1.0,1.0],"crossover_hz":80.0,"auto_crossover":false,"crossover_mode":"Lr24Both","auto_align_subs":true,"sub_use_delay":true,"eq":"None","bass_shelf_db":4.0,"rt60_s":0.4,"objects":[{"kind":"Rug","x":1.0,"y":2.0,"w":2.0,"d":1.4,"h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"sill":0.9}}],"panels":[]}"#;
    let mut lay: Layout = serde_json::from_str(old).unwrap();
    assert_eq!(lay.floor_covering, FloorCovering::Hard);
    assert_eq!(serde_json::to_string(&lay).unwrap(), old);
    // Making it safe adds no key either.
    lay.clamp_into_room();
    assert_eq!(serde_json::to_string(&lay).unwrap(), old);

    // Each carpet is written and read back; choosing the hard floor again leaves no key.
    for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
        assert!(lay.set_floor_covering(covering));
        let saved = serde_json::to_string(&lay).unwrap();
        assert!(saved.contains("\"floor_covering\""), "{saved}");
        let back: Layout = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.floor_covering, covering);
        assert_eq!(back, lay);
    }
    assert!(lay.set_floor_covering(FloorCovering::Hard));
    assert_eq!(serde_json::to_string(&lay).unwrap(), old);
}

#[test]
fn the_choices_keep_their_order_names_and_descriptions() {
    let names = ["Hard floor", "Thin carpet", "Carpet", "Carpet on underlay"];
    let descriptions =
        ["Wood, laminate or tiles", "Thin carpet, glued down", "Carpet, no underlay", "Pile carpet on underlay"];
    for (i, covering) in FloorCovering::ALL.into_iter().enumerate() {
        assert_eq!(covering.index(), i as i32);
        assert_eq!(covering.name(), names[i]);
        assert_eq!(covering.description(), descriptions[i]);
        assert_eq!(covering.is_hard(), i == 0);
    }
    assert_eq!(FloorCovering::default(), FloorCovering::Hard);
    assert_eq!(Layout::default().floor_covering, FloorCovering::Hard);
}

#[test]
fn a_carpet_never_absorbs_less_than_the_bare_floor() {
    for (covering, name, alpha) in EXPECTED {
        let mat = covering.material();
        assert_eq!(mat.name, name);
        assert_eq!(mat.alpha, alpha, "{covering:?}");
        assert!((0..NB).all(|b| mat.alpha[b] >= FLOOR.alpha[b]));
        // A carpet scatters as a rug does; the hard floor is as it was.
        assert_eq!(mat.scattering, if covering.is_hard() { FLOOR.scattering } else { RUG.scattering });
    }
    assert_eq!(*FloorCovering::Hard.material(), FLOOR);
}

#[test]
fn the_whole_floor_has_the_covering_in_the_absorption_list() {
    assert!(l_room_with_bay().is_valid());
    for (room, area) in [(room(), 27.0), (l_room_with_bay(), 26.0)] {
        assert!((room.floor_area() - area).abs() < 1e-9, "{}", room.floor_area());
        for (covering, name, alpha) in EXPECTED {
            let scene = Scene::new(&layout_in(room, covering));
            let (parts, surface) = scene.absorption();
            let got = row(&parts, name).unwrap_or_else(|| panic!("no row {name} in {parts:?}"));
            for b in 0..NB {
                assert!((got[b] - area * alpha[b]).abs() < 1e-9, "{covering:?} band {b}: {}", got[b]);
            }
            // One floor row only, and the room's surface is what it was.
            let floor_rows = parts.iter().filter(|(n, _)| EXPECTED.iter().any(|(_, f, _)| n == f)).count();
            assert_eq!(floor_rows, 1, "{parts:?}");
            let (hard_parts, hard_surface) = Scene::new(&layout_in(room, FloorCovering::Hard)).absorption();
            assert_eq!(surface, hard_surface);
            // Nothing but the floor row changes.
            for (n, a) in &parts {
                if n != name {
                    assert_eq!(row(&hard_parts, n), Some(a), "{n}");
                }
            }
        }
    }
}

#[test]
fn the_hard_floor_gives_the_results_of_a_layout_without_the_setting() {
    let mut plain = Layout::preset(room(), LayoutPreset::Stereo);
    plain.objects.push(RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.5, 2.0));
    plain.objects.push(plain.new_object(ObjectKind::Sofa));
    let mut hard = plain.clone();
    assert!(!hard.set_floor_covering(FloorCovering::Hard));
    assert_eq!(hard, plain);
    assert_eq!(Scene::new(&hard).absorption(), Scene::new(&plain).absorption());
    assert_eq!(FloorCovering::Hard.rug_material(), RUG);
    for o in &plain.objects {
        let on_hard = object_absorption_on(plain.room, o, &[], FloorCovering::Hard);
        assert_eq!(on_hard, object_absorption_in(plain.room, o));
        assert_eq!(on_hard, object_absorption(o));
    }
}

#[test]
fn reverberation_falls_from_the_hard_floor_to_carpet_on_underlay() {
    for room in [room(), l_room_with_bay()] {
        let hard = Scene::new(&layout_in(room, FloorCovering::Hard));
        let (hard_eyring, hard_sabine) = (hard.eyring(), hard.sabine());
        for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
            let scene = Scene::new(&layout_in(room, covering));
            let (eyring, sabine) = (scene.eyring(), scene.sabine());
            // 125 and 250 Hz: no carpet adds anything to the bare floor there.
            assert_eq!((&eyring[..2], &sabine[..2]), (&hard_eyring[..2], &hard_sabine[..2]));
            assert!((2..NB).all(|b| eyring[b] < hard_eyring[b] && sabine[b] < hard_sabine[b]), "{covering:?}");
        }
        // Carpet on underlay absorbs the most from 500 Hz up.
        let thick = Scene::new(&layout_in(room, FloorCovering::CarpetOnUnderlay)).eyring();
        for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet] {
            let other = Scene::new(&layout_in(room, covering)).eyring();
            assert!((2..NB).all(|b| thick[b] < other[b]), "{covering:?}");
        }
    }
    // The traced decay follows, and the result names the covering.
    let hard = run(&layout_with(FloorCovering::Hard));
    let carpet = run(&layout_with(FloorCovering::CarpetOnUnderlay));
    assert!(carpet.rt_mid() < 0.8 * hard.rt_mid(), "{} vs {}", carpet.rt_mid(), hard.rt_mid());
    assert!(carpet.eyring[3] < 0.8 * hard.eyring[3]);
    assert!(row(&carpet.absorption, "Carpet on underlay").is_some() && row(&carpet.absorption, "Floor").is_none());
    assert!(row(&hard.absorption, "Floor").is_some());
    // So does the clarity map, worked out from the same surfaces.
    let c50 = |covering| {
        let lay = layout_with(covering);
        crate::acoustics::clarity_map(&lay, &[lay.seat.x], &[lay.seat.y], &AtomicBool::new(false)).unwrap().1
    };
    assert!(c50(FloorCovering::CarpetOnUnderlay) > c50(FloorCovering::Hard) + 0.5);
}

#[test]
fn the_bass_model_is_the_same_for_every_covering() {
    for room in [room(), l_room_with_bay()] {
        let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
        lay.objects.push(RoomObject::new(ObjectKind::Soffit, 0.21, 0.21));
        let hard = analyze(&lay);
        for covering in FloorCovering::ALL {
            lay.floor_covering = covering;
            let a = analyze(&lay);
            assert_eq!(a.curve, hard.curve, "{covering:?}");
            assert_eq!(a.bass_components, hard.bass_components);
            assert_eq!(a.modes, hard.modes, "{covering:?}");
            assert_eq!(
                (
                    a.scores.bass,
                    a.scores.bass_band,
                    a.scores.consistency,
                    a.scores.image,
                    a.scores.boundary,
                    a.scores.boundary_available,
                    a.scores.rough_db,
                ),
                (
                    hard.scores.bass,
                    hard.scores.bass_band,
                    hard.scores.consistency,
                    hard.scores.image,
                    hard.scores.boundary,
                    hard.scores.boundary_available,
                    hard.scores.rough_db,
                ),
                "{covering:?}"
            );
            assert_eq!(a.schroeder_hz, hard.schroeder_hz);
            assert_eq!(a.boundaries, hard.boundaries);
        }
    }
}

#[test]
fn a_rug_on_a_carpet_never_absorbs_less_than_the_carpet() {
    let by_hand = [
        (FloorCovering::Hard, [0.10, 0.15, 0.30, 0.45, 0.60, 0.65]),
        (FloorCovering::ThinCarpet, [0.10, 0.15, 0.30, 0.45, 0.60, 0.65]),
        (FloorCovering::Carpet, [0.10, 0.15, 0.30, 0.45, 0.60, 0.65]),
        (FloorCovering::CarpetOnUnderlay, [0.10, 0.15, 0.30, 0.60, 0.75, 0.80]),
    ];
    let rug = RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.5, 2.0);
    for (covering, alpha) in by_hand {
        let mat = covering.rug_material();
        assert_eq!((mat.name, mat.alpha, mat.scattering), ("Rug", alpha, RUG.scattering), "{covering:?}");
        let floor = covering.material();
        assert!((0..NB).all(|b| mat.alpha[b] >= floor.alpha[b] && mat.alpha[b] >= RUG.alpha[b]));

        // In the absorption list: 5 m² of rug at those values, the other 22 m² of floor.
        let mut lay = layout_with(covering);
        lay.objects.push(rug);
        let (parts, _) = Scene::new(&lay).absorption();
        let (got_rug, got_floor) = (row(&parts, "Rug").unwrap(), row(&parts, floor.name).unwrap());
        for b in 0..NB {
            assert!((got_rug[b] - 5.0 * alpha[b]).abs() < 1e-9, "{covering:?} band {b}");
            assert!((got_floor[b] - 22.0 * floor.alpha[b]).abs() < 1e-9, "{covering:?} band {b}");
        }
        // What the rug adds is net of the covering under it, and never negative.
        let added = object_absorption_on(lay.room, &rug, &[], covering).unwrap();
        for b in 0..NB {
            assert!((added[b] - 5.0 * (alpha[b] - floor.alpha[b])).abs() < 1e-9 && added[b] >= 0.0);
        }
        // A sofa stands on the covering: the floor it covers is taken off at the covering's values.
        let sofa = lay.new_object(ObjectKind::Sofa);
        let on_hard = object_absorption(&sofa).unwrap();
        let on_this = object_absorption_on(lay.room, &sofa, &[], covering).unwrap();
        let foot = sofa.w * sofa.d;
        for b in 0..NB {
            assert!((on_hard[b] - on_this[b] - foot * (floor.alpha[b] - FLOOR.alpha[b])).abs() < 1e-9);
            assert!(on_this[b] > 0.0);
        }
    }
}

#[test]
fn the_floor_reflection_meets_the_covering_or_the_rug_on_it() {
    let hard = run(&layout_with(FloorCovering::Hard));
    let floor_of = |a: &Acoustics| a.speakers[0].reflections.iter().find(|r| r.surface == Surface::Floor).cloned();
    let f_hard = floor_of(&hard).unwrap();
    assert_eq!(f_hard.material, "Floor");
    for (covering, name, alpha) in EXPECTED {
        let lay = layout_with(covering);
        let f = floor_of(&run(&lay)).unwrap();
        assert_eq!(f.material, name);
        assert_eq!(describe_surface(&lay, &f), if covering.is_hard() { "floor" } else { "carpet" });
        assert_eq!((f.point, f.delay_ms), (f_hard.point, f_hard.delay_ms));
        // Weaker than off the hard floor by what the covering absorbs and scatters.
        let mat = covering.material();
        for (b, (&a, &fl)) in alpha.iter().zip(&FLOOR.alpha).enumerate() {
            let kept = (1.0 - a) * (1.0 - mat.scattering[b]) / ((1.0 - fl) * (1.0 - FLOOR.scattering[b]));
            assert!((f.level_db[b] - f_hard.level_db[b] - 10.0 * kept.log10()).abs() < 1e-9, "{covering:?} {b}");
        }
        // A rug under the reflection point: the rug as it absorbs on that covering.
        let mut rug = lay.clone();
        rug.objects.push(RoomObject::sized(ObjectKind::Rug, 0.25, 0.5, 4.0, 3.5));
        let f_rug = floor_of(&run(&rug)).unwrap();
        assert_eq!(f_rug.material, "Rug");
        assert_eq!(describe_surface(&rug, &f_rug), "rug");
        assert!((0..NB).all(|b| f_rug.level_db[b] <= f.level_db[b] + 1e-9), "{covering:?}");
    }
}

#[test]
fn a_covering_treats_the_floor_reflection_only_if_it_absorbs_as_a_rug_does() {
    let treats = [false, false, false, true];
    // The bands are 125 Hz to 4 kHz; the mids and treble start at 500 Hz, the third.
    assert_eq!((crate::acoustics::BANDS_HZ[2], NB), (500.0, 6));
    let mean = |alpha: Bands| alpha[2..].iter().sum::<f64>() / 4.0;
    assert!((mean(RUG.alpha) - 0.5).abs() < 1e-12);
    for (covering, treated) in FloorCovering::ALL.into_iter().zip(treats) {
        assert_eq!(covering.treats_floor_reflection(), treated);
        assert_eq!(mean(covering.material().alpha) >= mean(RUG.alpha), treated, "{covering:?}");
        // The flag never contradicts the simulated reflection: a covering that treats it
        // absorbs no less in any band of the mids and treble than one that does not.
        for other in FloorCovering::ALL.into_iter().filter(|o| !o.treats_floor_reflection()) {
            let (a, b) = (covering.material().alpha, other.material().alpha);
            assert!(!treated || (2..NB).all(|i| a[i] >= b[i]), "{covering:?} against {other:?}");
        }
        let mut lay = layout_with(covering);
        let a = analyze(&lay);
        assert!(!a.floor_reflections.is_empty());
        assert!(a.floor_reflections.iter().all(|f| !f.on_rug && f.treated == treated), "{covering:?}");
        // No rug in the room: no tip about one.
        assert!(!a.tips.iter().any(|t| t.full().contains("rug under") || t.text.contains("The rug")));

        // A rug away from the reflection points: the tip to move it is not shown on a carpet.
        let f = a.floor_reflections[0];
        lay.objects.push(RoomObject::sized(ObjectKind::Rug, 0.25, f.y + 0.8, 4.0, 1.4));
        let off = analyze(&lay);
        assert!(off.floor_reflections.iter().all(|f| !f.on_rug && f.treated == treated));
        assert_eq!(off.tips.iter().any(|t| t.text.contains("off the rug")), !treated, "{covering:?}");
        // A rug under them treats them on any floor. It is credited with that unless the
        // covering under it already does as much.
        lay.objects[0].y = f.y - 0.7;
        let on = analyze(&lay);
        assert!(on.floor_reflections.iter().all(|f| f.on_rug && f.treated), "{covering:?}");
        assert_eq!(on.tips.iter().any(|t| t.text.contains("The rug covers")), !treated, "{covering:?}");
        assert!(!on.tips.iter().any(|t| t.text.contains("off the rug")));
        if treated {
            // Under the rug the reflection is no weaker from 500 Hz up than on the covering.
            let (rug, floor) = (covering.rug_material().alpha, covering.material().alpha);
            assert!((2..NB).all(|i| rug[i] == floor[i]), "{covering:?}");
        }
        // The flag changes no non-reflection score; a rug off the bounce leaves all scores alone.
        assert_eq!(
            (on.scores.bass, on.scores.consistency, on.scores.image, on.scores.boundary, on.scores.rough_db),
            (a.scores.bass, a.scores.consistency, a.scores.image, a.scores.boundary, a.scores.rough_db)
        );
        assert_eq!(off.scores, a.scores);
    }
}

/// The bass maps do not read the covering, so they are kept across a change of it; the clarity
/// map and the simulation do read it and are not.
#[test]
fn the_covering_leaves_the_bass_maps_as_they_are_and_changes_clarity() {
    use crate::planner::{heatmap, side_heatmap, wave_volume, Heatmap, MapKind};
    let cancel = AtomicBool::new(false);
    let mut hard = Layout::preset(room(), LayoutPreset::StereoSub);
    hard.objects.push(RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.5, 2.0));
    let bits = |m: Option<Heatmap>| -> Vec<u64> {
        let m = m.expect("a map");
        m.values.iter().chain(m.phase.iter().flatten()).map(|v| v.to_bits()).collect()
    };
    let bass_only = MapKind::Frequency { hz: 52.0 };
    let reads_floor = [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Clarity];
    for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
        let lay = Layout { floor_covering: covering, ..hard.clone() };
        assert!(lay.same_map_as(&hard, bass_only) && hard.same_map_as(&lay, bass_only), "{covering:?}");
        assert!(bits(heatmap(&lay, bass_only, 2.0, &cancel)) == bits(heatmap(&hard, bass_only, 2.0, &cancel)));
        assert!(
            bits(side_heatmap(&lay, bass_only, 2.0, &cancel)) == bits(side_heatmap(&hard, bass_only, 2.0, &cancel))
        );
        let mut kept = lay.clone();
        kept.keep_map_inputs(bass_only);
        assert_eq!(kept, hard);
        let (v, v_hard) =
            (wave_volume(&lay, 52.0, 2.0, &cancel).unwrap(), wave_volume(&hard, 52.0, 2.0, &cancel).unwrap());
        assert!(format!("{v:?}") == format!("{v_hard:?}"));

        // Seat, Speaker, and Clarity maps (all include early-reflection scoring) and the
        // simulation follow the covering.
        for kind in reads_floor {
            assert!(!lay.same_map_as(&hard, kind), "{covering:?} {kind:?}");
            let mut kept = lay.clone();
            kept.keep_map_inputs(kind);
            assert_eq!(kept, lay);
        }
        assert!(
            bits(heatmap(&lay, MapKind::Clarity, 2.0, &cancel)) != bits(heatmap(&hard, MapKind::Clarity, 2.0, &cancel))
        );
        assert!(run(&lay) != run(&hard));
        // A covering and another change together: nothing is kept.
        let mut moved = lay.clone();
        moved.seat.x += 0.2;
        assert!(!moved.same_map_as(&hard, bass_only));
        assert!(reads_floor.into_iter().all(|kind| !moved.same_map_as(&hard, kind)));
    }
}

#[test]
fn a_rug_is_not_suggested_on_a_carpet() {
    // A bare room 9 m long: lively on any floor.
    let big = RoomDims::new(6.0, 9.0, 3.2);
    for covering in FloorCovering::ALL {
        let a = run(&layout_in(big, covering));
        let lively = a.tips.iter().find(|t| t.text.contains("The room is lively"));
        let lively = lively.unwrap_or_else(|| panic!("{covering:?}: {:?}", a.tips));
        assert_eq!(lively.detail.contains("a rug"), !covering.treats_floor_reflection(), "{covering:?}");
        assert!(lively.detail.contains("a sofa"));
    }
}

#[test]
fn changing_the_covering_is_one_step_back_and_never_reuses_a_result() {
    let mut lay = layout_with(FloorCovering::Hard);
    lay.objects.push(RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.5, 2.0));
    // A change is reported once, so it makes one undo step; a layout with another covering is
    // another layout. Undo itself is tested with the planner's undo history, in the app.
    let before = lay.clone();
    assert!(lay.set_floor_covering(FloorCovering::Carpet));
    assert!(!lay.set_floor_covering(FloorCovering::Carpet));
    assert_ne!(lay, before);
    assert!(lay.set_floor_covering(FloorCovering::Hard));
    assert_eq!(lay, before);

    // Results are kept by the layout they are for: two coverings never compare equal, and
    // their results differ.
    let results: Vec<(Layout, Acoustics)> = FloorCovering::ALL
        .into_iter()
        .map(|covering| {
            let lay = Layout { floor_covering: covering, ..before.clone() };
            let a = run(&lay);
            (lay, a)
        })
        .collect();
    for (i, (lay_a, a)) in results.iter().enumerate() {
        for (lay_b, b) in &results[i + 1..] {
            assert_ne!(lay_a, lay_b);
            assert_ne!(a.absorption, b.absorption);
            assert_ne!(a.eyring, b.eyring);
            assert_ne!(a.rt60, b.rt60);
        }
    }
}
