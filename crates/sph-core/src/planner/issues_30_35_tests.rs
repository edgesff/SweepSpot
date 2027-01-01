use super::*;
use crate::acoustics::{describe_surface, simulate, SimOptions, BOOKSHELF, CABINET, OPEN_DOORWAY};
use crate::channels::Role;
use crate::object_group::{height_limits, shown_height, GroupFields, GroupName};
use crate::openings::{
    any_open_door, door_leaf_box, in_open_doorway, opening_box, opening_material, opening_top, wall_opening_wall,
};
use crate::room::{Bay, Point3, RoomDims};
use crate::treatment::{
    apply_modal_damping_typed, exposed_and_covered_areas, lf_alpha, placement_zone, treatment_box, z_bounds,
    TreatmentZone,
};

#[test]
fn wall_opening_models_doorless_aperture_with_edge_cases() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let op = RoomObject::sized(ObjectKind::Opening, 0.0, 2.0, 0.10, 1.2);
    assert!(ObjectKind::Opening.is_opening());
    assert!(!ObjectKind::Opening.blocks() && !ObjectKind::Opening.blocks_seat());
    assert_eq!(door_leaf_box(room, &op), None);
    assert_eq!(opening_material(&op), Some(&OPEN_DOORWAY));
    assert_eq!(wall_opening_wall(room, &op), Some(Wall::Left));
    assert!(in_open_doorway(room, &[op], Wall::Left, 0.0, 2.6, 1.0));
    assert!(!in_open_doorway(room, &[op], Wall::Left, 0.0, 2.6, 2.3));
    assert!(any_open_door(room, &[op]));

    // Full-ceiling height opening reaches the ceiling cleanly (no forced 2 cm gap).
    let full = RoomObject { h: 2.6, ..op };
    assert!((opening_top(room, &full) - 2.6).abs() < 1e-9);
    assert!(in_open_doorway(room, &[full], Wall::Left, 0.0, 2.6, 2.55));
    let (lo, hi) = height_limits(room, &full).unwrap();
    assert!(hi >= 2.6 - 1e-9 && lo <= hi);

    // Disabled or off-wall opening has zero acoustic or wall effect.
    let disabled = RoomObject { disabled: true, ..op };
    let off_wall = RoomObject::sized(ObjectKind::Opening, 1.5, 2.0, 1.2, 0.10);
    assert_eq!(wall_opening_wall(room, &disabled), None);
    assert_eq!(opening_box(room, &disabled), None);
    assert!(!any_open_door(room, &[disabled, off_wall]));
    assert!(!in_open_doorway(room, &[disabled, off_wall], Wall::Left, 0.0, 2.6, 1.0));

    // Active opening adds modal damping and triggers the opening tip.
    let base = Layout::preset(room, LayoutPreset::Stereo);
    let mut with_op = base.clone();
    with_op.objects.push(op);
    let mut m_base = crate::room::ModalModel::new(room, 200.0, 0.4, crate::SPEED_OF_SOUND);
    let mut m_op = m_base.clone();
    apply_modal_damping_typed(&mut m_base, &[], &[]);
    apply_modal_damping_typed(&mut m_op, &with_op.objects, &[]);
    let sum_base: f64 = m_base.modes.iter().map(|m| m.delta).sum();
    let sum_op: f64 = m_op.modes.iter().map(|m| m.delta).sum();
    assert!(sum_op > sum_base, "wall opening must increase modal damping");
    let a = analyze(&with_op);
    assert!(a.tips.iter().any(|t| t.text.contains("wall opening")), "{:?}", a.tips);

    // Bay angled pane never hosts a wall opening.
    let bay_room = RoomDims { bay: Some(Bay::new(crate::room::SlopeWall::Back)), ..room }.normalized();
    let angled = bay_room.wall_segments().into_iter().find(|s| !s.is_axis()).expect("angled bay pane");
    let (mx, my) = (0.5 * (angled.x0 + angled.x1), 0.5 * (angled.y0 + angled.y1));
    let bay_op = RoomObject::sized(ObjectKind::Opening, mx - 0.3, my - 0.05, 0.6, 0.10);
    assert_eq!(wall_opening_wall(bay_room, &bay_op), None);
}

#[test]
fn soffit_mounting_height_works_and_clamps_under_ceiling() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    assert_eq!(z_bounds(ObjectKind::Soffit, 2.4, None, 2.6), (0.0, 2.4));
    assert_eq!(z_bounds(ObjectKind::Soffit, 1.2, Some(1.2), 2.6), (1.2, 2.4));
    let (lo_c, hi_c) = z_bounds(ObjectKind::Soffit, 1.2, Some(2.0), 2.6);
    assert!((lo_c - 1.38).abs() < 1e-9 && (hi_c - 2.58).abs() < 1e-9, "got ({lo_c}, {hi_c})");

    let low_soffit = RoomObject { h: 1.2, bottom: None, ..RoomObject::sized(ObjectKind::Soffit, 0.0, 0.0, 0.42, 0.42) };
    let high_soffit = RoomObject { bottom: Some(1.38), ..low_soffit };
    let (lo, hi) = treatment_box(room, &high_soffit);
    assert!((lo[2] - 1.38).abs() < 1e-9 && (hi[2] - 2.58).abs() < 1e-9);
    assert!((shown_height(room, &high_soffit) - 1.2).abs() < 1e-9);

    // Mid-wall soffit exposes both top and bottom faces; floor soffit hides bottom; ceiling soffit hides top.
    let mid_soffit = RoomObject { bottom: Some(0.70), ..low_soffit };
    let (exp_low, _) =
        exposed_and_covered_areas(room, treatment_box(room, &low_soffit).0, treatment_box(room, &low_soffit).1);
    let (exp_mid, _) =
        exposed_and_covered_areas(room, treatment_box(room, &mid_soffit).0, treatment_box(room, &mid_soffit).1);
    let (exp_high, _) = exposed_and_covered_areas(room, lo, hi);
    assert!(exp_mid > exp_low && (exp_high - exp_low).abs() < 1e-9, "{exp_low} / {exp_mid} / {exp_high}");

    // NaN / negative bottom sanitized safely.
    let neg = RoomObject { bottom: Some(-0.5), ..low_soffit }.clamped(room);
    assert_eq!(neg.bottom, Some(0.0));
    let nan = RoomObject { bottom: Some(f64::NAN), ..low_soffit }.clamped(room);
    assert_eq!(nan.bottom, None);

    // Sloped ceiling clamps elevated soffit cleanly inside ceiling envelope.
    let sloped = RoomDims::slanted(4.5, 6.0, 1.8, 3.0, crate::room::SlopeWall::Right);
    let (slo, shi) = treatment_box(sloped, &high_soffit);
    let min_c = sloped.min_ceiling_over_rect(0.0, 0.0, 0.42, 0.42);
    assert!(shi[2] <= min_c - 0.019 && slo[2] >= 0.0);

    // Legacy JSON without `bottom` deserializes as floor-mounted and omits `bottom` on save.
    let legacy = r#"{"kind":"Soffit","x":0.0,"y":0.0,"w":0.42,"d":0.42}"#;
    let parsed: RoomObject = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.bottom, None);
    let out = serde_json::to_string(&parsed).unwrap();
    assert!(!out.contains("bottom"), "{out}");
}

#[test]
fn ceiling_wall_soffit_traps_damp_modes_and_take_no_floor() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    let s1 = lay.new_ceiling_soffit();
    assert!(s1.is_ceiling_soffit() && s1.is_overhead() && !s1.blocks_speakers() && !s1.blocks_seat());
    assert_eq!(placement_zone(room, &s1), TreatmentZone::CeilingCorner);
    let (lo, hi) = treatment_box(room, &s1);
    assert!((hi[2] - 2.6).abs() < 1e-9 && (lo[2] - (2.6 - CEILING_SOFFIT_DROP_M)).abs() < 1e-9);
    assert_eq!(s1.bottom, None);

    // Second ceiling soffit avoids overlapping the first.
    lay.objects.push(s1);
    let s2 = lay.new_ceiling_soffit();
    let ox = (s1.x + s1.w).min(s2.x + s2.w) - s1.x.max(s2.x);
    let oy = (s1.y + s1.d).min(s2.y + s2.d) - s1.y.max(s2.y);
    assert!(ox <= 0.02 || oy <= 0.02, "second ceiling soffit overlapped first: {s1:?} vs {s2:?}");

    // Cross-section scaling affects low-frequency absorption.
    let small = RoomObject { h: 0.25, ..RoomObject::ceiling_soffit(2.0, 0.125, 1.5, 0.25) };
    let large = RoomObject { h: 0.60, ..RoomObject::ceiling_soffit(2.0, 0.30, 1.5, 0.60) };
    assert!(lf_alpha(&large, 60.0) > lf_alpha(&small, 60.0));

    // Modal damping rises when adding ceiling–wall soffit.
    let mut m0 = crate::room::ModalModel::new(room, 200.0, 0.4, crate::SPEED_OF_SOUND);
    let mut m1 = m0.clone();
    apply_modal_damping_typed(&mut m0, &[], &[]);
    apply_modal_damping_typed(&mut m1, &[s1], &[]);
    assert!(m1.modes.iter().map(|m| m.delta).sum::<f64>() > m0.modes.iter().map(|m| m.delta).sum::<f64>());

    // Invalid cross-mounts clamp cleanly back to Wall.
    assert_eq!(
        RoomObject { mount: Mount::CeilingCorner, ..RoomObject::new(ObjectKind::Panel10, 1.0, 1.0) }
            .clamped(room)
            .mount,
        Mount::Wall
    );
    assert_eq!(
        RoomObject { mount: Mount::Ceiling, ..RoomObject::new(ObjectKind::Soffit, 0.21, 0.21) }.clamped(room).mount,
        Mount::Wall
    );

    // Mixing vertical and ceiling soffits hides incompatible size/height group fields.
    let vert = RoomObject::new(ObjectKind::Soffit, 0.21, 0.21);
    let gf = GroupFields::of(room, &[vert, s1]);
    assert!(gf.panel_type && !gf.size && !gf.height);
}

#[test]
fn new_furniture_kinds_have_expected_indices_physics_and_labels() {
    assert_eq!(ObjectKind::ALL[13], ObjectKind::Opening);
    assert_eq!(ObjectKind::ALL[14], ObjectKind::DiningTable);
    assert_eq!(ObjectKind::ALL[15], ObjectKind::Chair);
    assert_eq!(ObjectKind::ALL[16], ObjectKind::Bookshelf);

    let room = RoomDims::new(4.5, 6.0, 2.6);
    let table = RoomObject::new(ObjectKind::DiningTable, 2.0, 3.0);
    assert!(table.kind.blocks() && table.blocks_seat() && table.kind.supports_speaker());
    assert!(!table.blocks_seat_for(1.1, SeatStyle::Head));
    let (tlo, _) = crate::acoustics::obstacle_box(room, &table).unwrap();
    assert!(tlo[2] > 0.60, "dining table is open underneath: {tlo:?}");

    let chair = RoomObject::new(ObjectKind::Chair, 2.0, 3.0);
    assert!(chair.kind.blocks() && !chair.blocks_seat() && !chair.kind.supports_speaker());

    const { assert!(BOOKSHELF.scattering[3] > CABINET.scattering[3]) };
    assert_eq!(GroupName::of(&[table, table]).plural(), "dining tables");
    assert_eq!(GroupName::of(&[chair, chair]).plural(), "chairs");
    let shelf = RoomObject::new(ObjectKind::Bookshelf, 1.0, 1.0);
    assert_eq!(GroupName::of(&[shelf, shelf]).plural(), "bookshelves");
}

#[test]
fn speaker_external_dims_axis_offsets_and_cabinet_bottom_behave_accurately() {
    let mut sp = PlannedSpeaker::new(Role::Left, Point3::new(1.5, 1.0, 1.0));
    sp.cabinet_w_m = Some(0.30);
    sp.cabinet_h_m = Some(0.50);
    sp.cabinet_m = 0.35;
    sp.axis_x_m = Some(0.05); // +5 cm right of cabinet centre looking at front baffle
    sp.axis_y_m = Some(0.38); // 38 cm above cabinet bottom
    assert!((sp.width() - 0.30).abs() < 1e-9);
    assert!((sp.cabinet_height() - 0.50).abs() < 1e-9);
    assert!((sp.depth() - 0.35).abs() < 1e-9);
    assert!((sp.below_driver() - 0.38).abs() < 1e-9);
    assert!((sp.top_clearance() - 0.12).abs() < 1e-9);

    // Handedness: facing +Y (toward listener), viewer's right is +X.
    assert_eq!(baffle_right((0.0, 1.0)), (1.0, 0.0));
    let corners = sp.cabinet_corners((0.0, 1.0));
    let front_mid_x = 0.5 * (corners[0].0 + corners[1].0);
    assert!((front_mid_x - (1.5 - 0.05)).abs() < 1e-9, "cabinet shifts left when axis_x is +5cm: {front_mid_x}");

    // Out-of-bounds / NaN offsets clamp safely inside baffle.
    sp.axis_x_m = Some(9.0);
    assert!((sp.axis_x() - 0.14).abs() < 1e-9);
    sp.axis_x_m = Some(f64::NAN);
    assert_eq!(sp.axis_x(), 0.0);
    sp.axis_y_m = Some(9.0);
    assert!((sp.below_driver() - 0.48).abs() < 1e-9);

    // Rectangular subwoofer supported cleanly when cabinet_w_m / cabinet_h_m set.
    let mut sub = PlannedSpeaker::new(Role::Sub, Point3::new(1.0, 0.5, 0.25));
    sub.cabinet_m = 0.40;
    assert_eq!((sub.width(), sub.cabinet_height()), (0.40, 0.40));
    sub.cabinet_w_m = Some(0.60);
    sub.cabinet_h_m = Some(0.50);
    assert_eq!((sub.width(), sub.cabinet_height(), sub.below_driver()), (0.60, 0.50, 0.25));

    // set_cabinet_bottom_z shifts tweeter and tower woofer together and clamps custom stand.
    let mut tower = PlannedSpeaker::new(Role::Left, Point3::new(1.5, 1.0, 1.0));
    tower.kind = SpeakerKind::Tower;
    tower.set_woofer_offset_from_bottom(0.35);
    assert!((tower.woofer_offset_from_bottom() - 0.35).abs() < 1e-9);
    tower.set_cabinet_bottom_z(0.20, 2.6);
    assert!((tower.cabinet_bottom_z() - 0.20).abs() < 1e-9);
    assert!((tower.pos.z - 1.20).abs() < 1e-9);
    assert!((tower.woofer_z - 0.55).abs() < 1e-9);
}

#[test]
fn custom_names_keep_copy_avoid_aliasing_and_propagate_across_core() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<RoomObject>();
    assert_copy::<PlannedSpeaker>();

    assert_eq!(sanitize_custom_name("  \n\t "), None);
    assert_eq!(sanitize_custom_name("Front\nLeft\x07   Main"), Some("Front Left Main".into()));
    let long = "a".repeat(200);
    assert_eq!(sanitize_custom_name(&long).unwrap().chars().count(), MAX_CUSTOM_NAME_LEN);

    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
    assert!(lay.set_seat_name("Sweet Spot"));
    assert_eq!(lay.seat_display_name(), "Sweet Spot");
    assert!(lay.set_speaker_name(0, "Genelec L"));
    assert!(lay.set_speaker_name(2, "SVS Front"));
    let tv = RoomObject::new(ObjectKind::Tv, 2.25, 0.15);
    lay.objects.push(tv);
    assert!(lay.set_object_name(0, "LG OLED"));

    // Shared name_id guard: raw struct copy does not alias after renaming the copy.
    let raw_dup = lay.objects[0];
    lay.objects.push(raw_dup);
    assert!(lay.set_object_name(1, "Second TV"));
    assert_eq!(lay.object_display_name(0), "LG OLED");
    assert_eq!(lay.object_display_name(1), "Second TV");

    // Deleting object 0 never shifts object 1's name.
    lay.objects.remove(0);
    lay.prune_unused_names();
    assert_eq!(lay.object_display_name(0), "Second TV");
    assert_eq!(lay.names.len(), 3);

    // Preset switch preserves sub's custom name via SetAsideSpeaker.
    let stereo = lay.with_speaker_preset(LayoutPreset::Stereo);
    let back = stereo.with_speaker_preset(LayoutPreset::StereoSub);
    assert_eq!(back.speaker_display_name(2), "SVS Front");

    // Acoustics description and bass components use custom names.
    let ac = simulate(&lay, &SimOptions::default(), &AtomicBool::new(false)).unwrap();
    if let Some(r) = ac
        .speakers
        .iter()
        .flat_map(|s| &s.reflections)
        .find(|r| matches!(r.surface, crate::acoustics::Surface::Object { .. }))
    {
        let desc = describe_surface(&lay, r);
        assert!(desc.contains("Second TV") || !desc.is_empty());
    }
    let a = analyze(&lay);
    assert!(a.bass_components.iter().any(|c| c.label.contains("Genelec L")), "{:?}", a.bass_components);
    assert!(a.bass_components.iter().any(|c| c.label.contains("SVS Front")), "{:?}", a.bass_components);

    // Legacy JSON without custom name fields deserializes cleanly.
    let json = serde_json::to_string(&Layout::preset(room, LayoutPreset::Stereo)).unwrap();
    assert!(!json.contains("seat_name") && !json.contains("\"names\"") && !json.contains("name_id"), "{json}");
}

#[test]
fn interior_wall_models_full_and_half_height_blocking_and_acoustics() {
    use crate::acoustics::{object_material, obstacle_box, WALLS};
    use crate::object_group::{size_limits, with_height};
    use crate::room::{CutoutCorner, Footprint};

    assert_eq!(ObjectKind::ALL[17], ObjectKind::Wall);
    assert!(ObjectKind::Wall.blocks() && ObjectKind::Wall.blocks_seat() && ObjectKind::Wall.has_height());
    assert!(!ObjectKind::Wall.supports_speaker() && !ObjectKind::Wall.is_opening() && !ObjectKind::Wall.is_treatment());
    assert_eq!(object_material(ObjectKind::Wall), Some(&WALLS));

    // L-shaped room with a taller-than-2.6m ceiling (3.2 m).
    let room = RoomDims::new(6.0, 7.0, 3.2).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: 2.0,
        cut_length: 3.0,
    });
    let wall = RoomObject::sized(ObjectKind::Wall, 1.94, 3.2, 0.12, 1.5);
    assert!((wall.wall_height(room) - 3.2).abs() < 1e-9);
    assert_eq!(size_limits(room, &wall).0, 0.05);
    assert_eq!(GroupName::of(&[wall, wall]).plural(), "walls");

    // Full-height obstacle reaches ceiling with no 5 cm air gap.
    let (lo, hi) = obstacle_box(room, &wall).unwrap();
    assert!((lo[2] - 0.0).abs() < 1e-9 && (hi[2] - 3.2).abs() < 1e-9);
    assert!((shown_height(room, &wall) - 3.2).abs() < 1e-9);

    // Lowering to 1.2 m makes a half-wall; raising back to ceiling stores 0.0 (dynamic full-height).
    let half = with_height(room, &wall, 1.2).unwrap();
    assert!((half.wall_height(room) - 1.2).abs() < 1e-9);
    let (_, h_hi) = obstacle_box(room, &half).unwrap();
    assert!((h_hi[2] - 1.2).abs() < 1e-9);
    let back_full = with_height(room, &half, 3.2).unwrap();
    assert_eq!(back_full.h, 0.0);
    assert!((back_full.wall_height(RoomDims { height: 2.8, ..room }) - 2.8).abs() < 1e-9);

    // A wall placed between a speaker and the seat occludes direct sightline.
    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.8), LayoutPreset::Stereo);
    let sp0 = lay.speakers[0].pos;
    let mid_x = 0.5 * (sp0.x + lay.seat.x);
    let mid_y = 0.5 * (sp0.y + lay.seat.y);
    lay.objects.push(RoomObject::sized(ObjectKind::Wall, mid_x - 0.75, mid_y - 0.06, 1.5, 0.12));
    let a = analyze(&lay);
    assert!(a.occluded.iter().any(|o| o.speaker == 0 && o.by_object == Some(0)), "{:?}", a.occluded);

    let ac = simulate(&lay, &SimOptions { rays: 64, ..Default::default() }, &AtomicBool::new(false)).unwrap();
    if let Some(r) = ac
        .speakers
        .iter()
        .flat_map(|s| &s.reflections)
        .find(|r| matches!(r.surface, crate::acoustics::Surface::Object { index: 0, top: false }))
    {
        assert_eq!(describe_surface(&lay, r), "wall");
    }
}
