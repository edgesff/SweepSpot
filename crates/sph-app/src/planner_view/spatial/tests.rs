use super::*;
use glam::vec3;

fn projection(room: RoomDims, side: bool) -> Projection {
    Projection::new(room, vec2(850., 460.), Camera { zoom: 1.55, pan: vec2(50., -31.), ..Default::default() }, side)
}

#[test]
fn screen_drag_round_trips_in_floor_and_side_views() {
    let room = RoomDims::new(4.5, 6., 2.6);
    let at = vec3(2., 3., 1.);
    let movement = vec2(42., -30.);
    for side in [true, false] {
        let p = projection(room, side);
        let delta = p.delta(movement, false);
        let actual = p.screen(at + delta) - p.screen(at);
        assert!(actual.truncate().distance(movement) < 0.001);
        assert_eq!(if side { delta.x } else { delta.z }, 0.);
        if !side {
            let up = p.delta(movement, true);
            assert_eq!(up.truncate(), Vec2::ZERO);
            assert!((p.screen(at + up).y - p.screen(at).y - movement.y).abs() < 0.001);
        }
    }
}

#[test]
fn picking_uses_frontmost_surface_and_ignores_path_overlay() {
    let room = RoomDims::new(4.5, 6., 2.6);
    let p = projection(room, true);
    let mut m = Mesh::new(room, p);
    for (x, id) in [(0.8, 2), (2., 1)] {
        m.item = Some(id);
        m.block_mat(mesh::Block::aligned(vec3(x, 2., 0.), vec3(x + 0.4, 3., 1.)), Vec3::ONE, mesh::MAT_FLAT);
    }
    let at = vec3(0.7, 2.4, 0.3);
    m.item = None;
    m.dot(at, 8., Vec3::X);
    assert_eq!(m.pick(p.screen(at).truncate()), Some(2));
    assert_eq!(m.pick(p.screen(at + Vec3::Z).truncate()), None);
}

#[test]
fn irregular_rooms_keep_cutouts_out_of_the_floor_mesh() {
    for footprint in [
        Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2., cut_length: 1. },
        Footprint::UShape { side: SlopeWall::Back, notch_width: 2., notch_depth: 1., notch_offset: 0.3 },
    ] {
        let room = RoomDims { footprint, ..RoomDims::double_gable(5., 6., 2.2, 3.8, 1.3) };
        let mut m = Mesh::new(room, projection(room, false));
        interior::shell(&mut m, &[], false, None);
        assert!(m.vertices.iter().flatten().all(|v| v.is_finite()));
        let mut area = 0.;
        for tri in m.vertices.as_chunks::<3>().0.iter().filter(|tri| tri[0][8] == 1.) {
            let [a, b, c] = [0, 1, 2].map(|i| vec2(tri[i][0], tri[i][1]));
            let mid = (a + b + c) / 3.;
            assert!(room.contains_xy(mid.x as f64, mid.y as f64));
            area += (b - a).perp_dot(c - a).abs() * 0.5;
        }
        assert!((area - 28.).abs() < 0.001);
    }
}

#[test]
fn reflection_layers_match_the_selected_speaker_and_inspector() {
    let layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    let a =
        acoustics::simulate(&layout, &SimOptions { rays: 64, ..Default::default() }, &AtomicBool::new(false)).unwrap();
    for kind in [1, 2, 3] {
        let r = reflection(&layout, &a, Some(2), kind, -1).unwrap();
        assert_eq!(r.speaker, 1);
        assert_eq!(layer(&layout, r.surface), kind);
    }
    for (row, r) in ranked(&a).into_iter().take(5).enumerate() {
        assert_eq!(reflection(&layout, &a, None, layer(&layout, r.surface), row as i32), Some(r));
    }
}

#[test]
fn the_ceiling_layer_shows_the_reflection_off_a_ceiling_panel() {
    let mut layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    let sim = |l: &Layout| {
        acoustics::simulate(l, &SimOptions { rays: 64, ..Default::default() }, &AtomicBool::new(false)).unwrap()
    };
    let bare = sim(&layout);
    let off_ceiling = reflection(&layout, &bare, Some(1), 1, -1).unwrap().clone();
    assert_eq!(off_ceiling.surface, Surface::Ceiling);

    // A panel under each speaker's ceiling reflection point: the ray now ends on the panel's
    // underside, is weaker, and is still the ceiling layer's ray for that speaker.
    let marks = sph_core::planner::analyze(&layout).ceiling_reflections;
    assert!(!marks.is_empty());
    for r in &marks {
        let panel = layout.ceiling_panel_for(r);
        layout.objects.push(panel);
    }
    let a = sim(&layout);
    for selected in [1, 2] {
        let r = reflection(&layout, &a, Some(selected), 1, -1).unwrap();
        assert_eq!(r.speaker + 1, selected);
        assert!(matches!(r.surface, Surface::Object { index, .. } if layout.objects[index].is_ceiling_panel()));
        assert_eq!(layer(&layout, r.surface), 1);
        assert!(r.level_db[4] < off_ceiling.level_db[4] - 6.0);
        assert!(r.point.z < layout.room.height - 0.05);
    }
    // Nothing of the ceiling panels is left in the furniture layer.
    assert!(a.speakers.iter().flat_map(|s| &s.reflections).all(|r| {
        layer(&layout, r.surface) != 5
            || !matches!(r.surface, Surface::Object { index, .. } if layout.objects[index].is_ceiling_panel())
    }));

    // Switched off, the panels are out of the way and the ray is the one off the ceiling again.
    for o in &mut layout.objects {
        o.disabled = true;
    }
    let off = sim(&layout);
    assert_eq!(reflection(&layout, &off, Some(1), 1, -1).unwrap().surface, Surface::Ceiling);
}

#[test]
fn the_wall_layer_shows_the_reflection_off_a_panel_on_a_wall() {
    let mut layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    layout.objects.clear();
    let sim = |l: &Layout| {
        acoustics::simulate(l, &SimOptions { rays: 64, ..Default::default() }, &AtomicBool::new(false)).unwrap()
    };
    // A 10 cm panel on the side wall at each wall reflection point of the plan, 10 cm off the wall.
    let marks = sph_core::planner::analyze(&layout).reflections;
    assert_eq!(marks.len(), 4);
    for r in &marks {
        let x = if r.x < 1.0 { 0.0 } else { layout.room.width - 0.10 };
        let panel = RoomObject::sized(ObjectKind::Panel10, x, r.y - 0.3, 0.10, 0.60);
        layout.objects.push(RoomObject { air_gap: Some(0.10), ..panel });
    }
    let on_panel = |l: &Layout, r: &acoustics::EarlyReflection| matches!(r.surface, Surface::Object { index, .. } if l.objects[index].is_wall_panel());
    let a = sim(&layout);
    // Each speaker's reflections off the panels are in the walls layer, where the plan has them:
    // on the panel's front face, 20 cm in front of the wall.
    let plan = sph_core::planner::analyze(&layout).reflections;
    for speaker in a.speakers.iter() {
        let off_panels: Vec<_> = speaker.reflections.iter().filter(|r| on_panel(&layout, r)).collect();
        assert!(off_panels.len() >= 2, "{}", off_panels.len());
        assert!(off_panels.iter().all(|r| layer(&layout, r.surface) == 3));
        for p in plan.iter().filter(|p| p.speaker == speaker.speaker) {
            assert!(p.panel.is_some());
            let near = |r: &&&acoustics::EarlyReflection| {
                (r.point.x - p.x).abs() < 1e-3 && (r.point.y - p.y).abs() < 1e-3 && (r.point.z - p.z).abs() < 1e-3
            };
            assert!(off_panels.iter().any(|r| near(&r)), "{p:?}");
        }
    }
    // None of them is left in the furniture layer, whichever face it is off.
    for index in 0..layout.objects.len() {
        for top in [false, true] {
            assert_eq!(layer(&layout, Surface::Object { index, top }), 3);
        }
    }

    // A panel standing free in the room stays with the furniture, a ceiling panel with the
    // ceiling, and furniture against a wall with the furniture.
    layout.objects.push(RoomObject::sized(ObjectKind::Panel10, 2.0, 4.8, 0.10, 0.60));
    layout.objects.push(RoomObject::ceiling_panel(ObjectKind::Panel10, 2.25, 3.0, true));
    layout.objects.push(RoomObject::sized(ObjectKind::Cabinet, 0.0, 4.5, 0.4, 0.8));
    let n = layout.objects.len();
    assert_eq!(layer(&layout, Surface::Object { index: n - 3, top: false }), 5);
    assert_eq!(layer(&layout, Surface::Object { index: n - 2, top: false }), 1);
    assert_eq!(layer(&layout, Surface::Object { index: n - 1, top: false }), 5);
    assert_eq!(layer(&layout, Surface::Object { index: n, top: false }), 5);

    // Switched off, the panels are out of the way and the walls layer has the walls again.
    for o in &mut layout.objects {
        o.disabled = true;
    }
    let off = sim(&layout);
    assert!(off.speakers.iter().flat_map(|s| &s.reflections).all(|r| !matches!(r.surface, Surface::Object { .. })));
    assert!(matches!(reflection(&layout, &off, Some(1), 3, -1).unwrap().surface, Surface::Wall(_)));
}

fn item_z_span(layout: &Layout, side: bool, item: usize) -> (f32, f32) {
    let mut m = Mesh::new(layout.room, projection(layout.room, side));
    interior::populate(&mut m, layout, &[]);
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for (tri, id) in m.vertices.as_chunks::<3>().0.iter().zip(m.item_ids()) {
        if *id == Some(item) && tri[0][8] != 3. && tri[0][8] != 4. {
            for v in tri {
                lo = lo.min(v[2]);
                hi = hi.max(v[2]);
            }
        }
    }
    (lo, hi)
}

#[test]
fn vertical_moves_keep_speaker_and_sofa_sizes_fixed_in_side_view() {
    let room = RoomDims::new(4.5, 6., 2.6);
    let mut layout = Layout::preset(room, LayoutPreset::StereoSub);
    layout.speakers[0].tilt_deg = Some(0.0);
    layout.speakers[1].kind = sph_core::planner::SpeakerKind::Tower;
    layout.speakers[1].tilt_deg = Some(0.0);

    let (stand_lo0, stand_hi0) = item_z_span(&layout, true, 1);
    let (tower_lo0, tower_hi0) = item_z_span(&layout, true, 2);
    let (sub_lo0, sub_hi0) = item_z_span(&layout, true, 3);
    let (seat_lo0, seat_hi0) = item_z_span(&layout, true, 0);

    layout.speakers[0].pos.z += 0.55;
    layout.speakers[1].pos.z += 0.45;
    layout.speakers[2].pos.z += 0.60;
    layout.seat.z += 0.50;

    let (stand_lo1, stand_hi1) = item_z_span(&layout, true, 1);
    let (tower_lo1, tower_hi1) = item_z_span(&layout, true, 2);
    let (sub_lo1, sub_hi1) = item_z_span(&layout, true, 3);
    let (seat_lo1, seat_hi1) = item_z_span(&layout, true, 0);

    assert!(((stand_hi1 - stand_lo1) - (stand_hi0 - stand_lo0)).abs() < 1e-4);
    assert!((stand_lo1 - stand_lo0 - 0.55).abs() < 1e-4);
    assert!(((tower_hi1 - tower_lo1) - (tower_hi0 - tower_lo0)).abs() < 1e-4);
    assert!((tower_lo1 - tower_lo0 - 0.45).abs() < 1e-4);
    assert!(((sub_hi1 - sub_lo1) - (sub_hi0 - sub_lo0)).abs() < 1e-4);
    assert!((sub_lo1 - sub_lo0 - 0.60).abs() < 1e-4);
    assert!(((seat_hi1 - seat_lo1) - (seat_hi0 - seat_lo0)).abs() < 1e-4);
    assert!((seat_lo1 - seat_lo0).abs() < 1e-4);
}

#[test]
fn side_slice_mesh_tracks_sloped_ceiling_and_cutouts() {
    let shaped = RoomDims {
        footprint: Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2., cut_length: 2. },
        ..RoomDims::double_gable(5., 6., 2.0, 3.4, 1.5)
    };
    let mut m = Mesh::new(shaped, projection(shaped, true));
    let x_slice = 3.5; // inside front wing (y <= 4), outside BackRight cutout (y > 4)
    interior::shell(&mut m, &[], false, Some(x_slice));
    let slice_tris: Vec<_> = m.vertices.as_chunks::<3>().0.iter().filter(|tri| tri[0][8] == 6.).collect();
    assert!(!slice_tris.is_empty());
    let (mut max_y, mut max_z) = (0.0_f32, 0.0_f32);
    for tri in slice_tris {
        for v in tri {
            assert!(v.iter().all(|x| x.is_finite()));
            max_y = max_y.max(v[1]);
            max_z = max_z.max(v[2]);
            assert!(v[1] <= 4.001, "slice must stay out of BackRight cutout: y={}", v[1]);
        }
    }
    assert!((max_y - 4.0).abs() < 0.01);
    let expected_peak = shaped.ceiling_height_at(x_slice, 2.0) as f32;
    assert!((max_z - expected_peak).abs() < 0.02, "max_z={max_z} vs expected={expected_peak}");
}

#[test]
fn cutting_planes_clip_to_irregular_room_and_do_not_block_picking() {
    let shaped = RoomDims {
        footprint: Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2., cut_length: 2. },
        ..RoomDims::slanted(5., 6., 1.8, 3.0, SlopeWall::Left)
    };
    let p = projection(shaped, false);
    let mut m = Mesh::new(shaped, p);
    m.item = Some(1);
    m.block_mat(mesh::Block::aligned(vec3(1.5, 2.0, 0.0), vec3(2.1, 2.6, 1.2)), Vec3::ONE, mesh::MAT_FLAT);
    m.item = None;

    let z_slice = 2.1; // above the low left-wall ceiling (1.8 m), so horizontal slice must clip on the left!
    let x_slice = 3.5; // inside front wing (y <= 4), outside BackRight cutout (y > 4)
    interior::cutting_planes(&mut m, false, Some(z_slice), Some(x_slice));

    assert!(!m.slices.is_empty());
    let horiz_tris: Vec<_> = m.slices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == 7.).collect();
    let vert_tris: Vec<_> = m.slices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == 8.).collect();
    let seam_tris: Vec<_> = m.slices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == 9.).collect();
    assert!(!horiz_tris.is_empty(), "expected clipped horizontal cutting plane triangles");
    assert!(!vert_tris.is_empty(), "expected clipped vertical cutting plane triangles");
    assert!(!seam_tris.is_empty(), "expected border and intersection seam strokes");

    for tri in horiz_tris {
        for v in tri {
            assert!(v.iter().all(|x| x.is_finite()));
            assert!((v[2] - z_slice as f32).abs() < 1e-4);
            let ceil = shaped.ceiling_height_at(v[0] as f64, v[1] as f64) as f32;
            assert!(ceil + 0.02 >= v[2], "horizontal slice leaked above sloped ceiling: z={} > ceil={ceil}", v[2]);
        }
    }
    for tri in vert_tris {
        for v in tri {
            assert!(v.iter().all(|x| x.is_finite()));
            assert!((v[0] - x_slice as f32).abs() < 1e-4);
            assert!(v[1] <= 4.001, "vertical slice leaked into BackRight cutout: y={}", v[1]);
        }
    }

    // Cutting planes live in m.slices so picking still hits items underneath.
    let target = p.screen(vec3(1.8, 2.3, 1.0)).truncate();
    assert_eq!(m.pick(target), Some(1));
}

#[test]
fn wgpu_pipelines_and_shaders_compile_for_slices_and_3d_waves() {
    use slint::wgpu_30::wgpu::*;
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
    let adapter = pollster_block(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster_block(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::LowPower,
            force_fallback_adapter: true,
            compatible_surface: None,
            ..Default::default()
        }))
    });
    let Ok(adapter) = adapter else {
        return; // No GPU or fallback adapter available in headless CI.
    };
    let Ok((device, queue)) = pollster_block(adapter.request_device(&DeviceDescriptor::default())) else {
        return;
    };

    let room = RoomDims::new(4.5, 6.0, 2.6);
    let layout = Layout::preset(room, LayoutPreset::StereoSub);
    let mut mesh = Mesh::new(room, projection(room, false));
    interior::shell(&mut mesh, &layout.objects, false, None);
    interior::populate(&mut mesh, &layout, &[]);
    interior::cutting_planes(&mut mesh, false, Some(1.0), Some(2.25));

    let vol = sph_core::planner::wave_volume(&layout, 95.0, 3.0, &AtomicBool::new(false)).unwrap();
    let vol_data = wave_vol::VolumeData {
        id: 1,
        dims: (vol.nx as u32, vol.ny as u32, vol.nz as u32),
        rgba8: std::sync::Arc::new(vol.pack_rgba8()),
        peak_phase: vol.peak_phase,
    };

    let mut renderer = gpu::Renderer::new(&device);
    let empty = Image::default();
    let img1 = renderer.draw(
        &device,
        &queue,
        gpu::DrawInput {
            mesh: &mesh,
            horiz_map: &empty,
            vert_map: &empty,
            surface_map_mode: 0.0,
            volume: None,
            dark: false,
            dpi: 1.0,
        },
    );
    assert!(img1.size().width > 0 && img1.size().height > 0);

    mesh.slices.clear();
    let img2 = renderer.draw(
        &device,
        &queue,
        gpu::DrawInput {
            mesh: &mesh,
            horiz_map: &empty,
            vert_map: &empty,
            surface_map_mode: 0.0,
            volume: Some((&vol_data, vol_data.peak_phase)),
            dark: true,
            dpi: 1.0,
        },
    );
    assert!(img2.size().width > 0 && img2.size().height > 0);
}

#[test]
fn stand_disabled_hides_floor_stand_and_desktop_stand_and_lifted_tower_start_at_surface() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut layout = Layout::preset(room, LayoutPreset::Stereo);
    layout.speakers[0].tilt_deg = Some(0.0);
    layout.speakers[1].tilt_deg = Some(0.0);

    // 1. Default floor stand-mount in 3D view reaches down to z = 0.0.
    let (lo_auto, hi_auto) = item_z_span(&layout, false, 1);
    assert!(lo_auto <= 0.005, "auto floor stand should touch floor: lo={lo_auto}");
    assert!((hi_auto - 1.135).abs() < 0.01, "cabinet top should be ~1.135: hi={hi_auto}");

    // 2. Disabling stand and sitting on a 75 cm desk: no geometry below 0.75 m.
    layout.speakers[0].lift_to(0.75, room.height);
    assert!(layout.speakers[0].stand_disabled);
    let (lo_nostand, hi_nostand) = item_z_span(&layout, false, 1);
    assert!((lo_nostand - 0.75).abs() < 0.01, "stand-disabled speaker should start at 0.75 m: lo={lo_nostand}");
    assert!((hi_nostand - (0.75 + 0.395)).abs() < 0.01, "hi={hi_nostand}");

    // 3. Adding a 15 cm desktop stand on the 75 cm desk: base starts at 0.75 m (NOT 0.0), top at 1.295 m.
    layout.speakers[0].set_stand_height(0.15, room.height);
    let (lo_desk_stand, hi_desk_stand) = item_z_span(&layout, false, 1);
    assert!(
        (lo_desk_stand - 0.75).abs() < 0.01,
        "desktop stand base must rest on 0.75 m desk, not floor: lo={lo_desk_stand}"
    );
    assert!((hi_desk_stand - (0.75 + 0.15 + 0.395)).abs() < 0.01, "hi={hi_desk_stand}");

    // 4. Lifted & raked tower on a 75 cm table: cabinet and spikes stay >= 0.75 m (never pierce to floor).
    layout.speakers[1].kind = sph_core::planner::SpeakerKind::Tower;
    layout.speakers[1].lift_to(0.75, room.height);
    layout.speakers[1].tilt_deg = Some(6.0);
    let (lo_tower, hi_tower) = item_z_span(&layout, false, 2);
    assert!(lo_tower >= 0.745, "lifted raked tower + spikes must rest on 0.75 m table, not floor: lo={lo_tower}");
    assert!(hi_tower > 1.85 && hi_tower < 1.95, "lifted tower top should be ~1.89 m: hi={hi_tower}");
}

#[test]
fn bay_window_and_openings_build_clean_3d_and_side_meshes() {
    use sph_core::planner::{Drapes, ObjectKind, RoomObject, WindowSpec};
    use sph_core::room::{Bay, SlopeWall};

    let bay = Bay {
        glass: WindowSpec { double: true, drapes: Drapes::Heavy, drapes_closed: false, sill: 0.4 },
        ..Bay::new(SlopeWall::Back)
    };
    let room = RoomDims::slanted(4.5, 6.6, 2.4, 3.2, SlopeWall::Back).with_bay(Some(bay)).normalized();
    let mut layout = Layout::preset(room, LayoutPreset::Stereo);
    let mut door = RoomObject::new(ObjectKind::Door, 0.45, 3.0);
    door.open = true;
    door.side_wall = true;
    let mut win = layout.new_object(ObjectKind::Window);
    win.window = WindowSpec { double: true, drapes: Drapes::Light, drapes_closed: true, sill: 0.8 };
    layout.objects.push(door);
    layout.objects.push(win);
    layout.clamp_into_room();

    for side in [false, true] {
        let mut mesh = Mesh::new(room, projection(room, side));
        interior::shell(&mut mesh, &layout.objects, false, side.then_some(layout.seat.x));
        interior::populate(&mut mesh, &layout, &[layout.speakers.len() + 1]);
        if !side {
            interior::cutting_planes(&mut mesh, false, Some(1.0), Some(layout.seat.x));
        }
        assert!(!mesh.vertices.is_empty());
        if !side {
            assert!(!mesh.slices.is_empty());
        }
    }
    // An open door must cut a real opening in the facing wall (no MAT_WALL vertices inside z < 2m at the doorway).
    let mut open_only = Mesh::new(room, projection(room, false));
    interior::shell(&mut open_only, &layout.objects, false, None);
    let wall_hits_in_doorway = open_only.vertices.as_chunks::<3>().0.iter().any(|tri| {
        tri[0][8] == mesh::MAT_WALL
            && tri.iter().all(|v| v[0].abs() < 0.05 && v[1] > 2.65 && v[1] < 3.35 && v[2] < 1.95)
    });
    assert!(!wall_hits_in_doorway, "open door should leave an actual opening in the 3D wall");
    // Closed drapes on a window must emit two distinct pleated drape panels (MAT_DRAPE).
    let mut pop_only = Mesh::new(room, projection(room, false));
    interior::populate(&mut pop_only, &layout, &[]);
    let drape_tris = pop_only.vertices.as_chunks::<3>().0.iter().filter(|tri| tri[0][8] == mesh::MAT_DRAPE).count();
    assert!(drape_tris >= 4, "expected twin pleated drapes (left + right panels), got {drape_tris} triangles");
    assert_eq!(layer(&layout, Surface::Bay), 3);
}

#[test]
fn multi_notch_and_multi_bay_build_clean_3d_and_side_meshes() {
    use sph_core::planner::{Drapes, WindowSpec};
    use sph_core::room::{Bay, SlopeWall, WallNotch};

    let back_bay = Bay {
        glass: WindowSpec { double: true, drapes: Drapes::Heavy, drapes_closed: true, sill: 0.4 },
        ..Bay::new(SlopeWall::Back)
    };
    let right_bay = Bay {
        offset: -0.4,
        glass: WindowSpec { double: false, drapes: Drapes::Light, drapes_closed: false, sill: 0.5 },
        ..Bay::new(SlopeWall::Right)
    };
    let mut room = RoomDims::new(6.0, 6.0, 2.6);
    room.length += back_bay.depth;
    room = room.with_bay_on(SlopeWall::Back, Some(back_bay));
    room.width += right_bay.depth;
    room = room
        .with_bay_on(SlopeWall::Right, Some(right_bay))
        .with_notch_on(SlopeWall::Front, Some(WallNotch { width: 1.2, depth: 0.8, offset: 0.5 }))
        .with_notch_on(SlopeWall::Left, Some(WallNotch { width: 1.2, depth: 0.8, offset: -0.4 }))
        .normalized();
    assert!(room.is_valid());
    let layout = Layout::preset(room, LayoutPreset::Stereo);
    for side in [false, true] {
        let mut mesh = Mesh::new(room, projection(room, side));
        interior::shell(&mut mesh, &layout.objects, false, side.then_some(layout.seat.x));
        interior::populate(&mut mesh, &layout, &[]);
        assert!(!mesh.vertices.is_empty());
        assert!(mesh.vertices.iter().all(|v| v.iter().all(|c| c.is_finite())));
    }
}

#[test]
fn wgsl_shaders_pass_strict_naga_uniformity_validation() {
    use slint::wgpu_30::wgpu::naga::front::wgsl;
    use slint::wgpu_30::wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

    for (name, src) in [("room.wgsl", include_str!("room.wgsl")), ("volume.wgsl", include_str!("volume.wgsl"))] {
        let module = wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name} parse error:\n{}", e.emit_to_string(src)));
        let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
        validator.validate(&module).unwrap_or_else(|e| panic!("{name} validation error:\n{}", e.emit_to_string(src)));
    }
}

#[test]
fn bay_header_follows_gable_peak_and_bay_walls_stay_flat() {
    use sph_core::room::{Bay, RidgeAxis, SlopeWall};

    // Front bay faces the default 3D camera (n = +Y, n·toward > 0).
    let mut room = RoomDims::gable(5.0, 6.0, 2.2, 3.4, RidgeAxis::FrontToBack);
    room.length += 0.6;
    room = room.with_bay_on(SlopeWall::Front, Some(Bay::new(SlopeWall::Front))).normalized();
    let mut mesh = Mesh::new(room, projection(room, false));
    interior::shell(&mut mesh, &[], false, None);
    let bay_h = room.bay_headers()[0].1 as f32;
    // Header at y = 0.6 must emit triangles rising to the gable peak (3.4 m), well above bay_h.
    let has_header_above_bay = mesh.vertices.as_chunks::<3>().0.iter().any(|tri| {
        tri[0][8] == mesh::MAT_WALL
            && tri.iter().all(|v| (v[1] - 0.6).abs() < 0.05)
            && tri.iter().any(|v| v[2] > bay_h + 0.25)
    });
    assert!(has_header_above_bay, "gable bay header should rise above bay_h={bay_h}");
    // Bay side/front walls (y < 0.55) must never spike above bay_h.
    let bay_wall_max_z = mesh
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|tri| tri[0][8] == mesh::MAT_WALL && tri.iter().any(|v| v[1] < 0.55))
        .flat_map(|tri| tri.iter().map(|v| v[2]))
        .fold(0.0_f32, f32::max);
    assert!(bay_wall_max_z <= bay_h + 0.02, "bay wall spiked to {bay_wall_max_z} > {bay_h}");
}

#[test]
fn spatial_3d_sub_is_wall_aligned_and_mains_follow_toe() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut layout = Layout::preset(room, LayoutPreset::StereoSub);
    layout.speakers[2].pos = Point3::new(0.6, 0.5, 0.3); // front-left corner → axis-aligned

    let mut mesh = Mesh::new(room, projection(room, false));
    interior::populate(&mut mesh, &layout, &[]);

    // Subwoofer cabinet vertices (item == 3, MAT_CABINET == 1) must have exact width/depth span
    // equal to SUB_SIZE_M (0.40 m), NOT sqrt(2) * 0.40 m from diagonal rotation toward the seat.
    let (mut min_x, mut max_x, mut min_y, mut max_y) =
        (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    for (tri, id) in mesh.vertices.as_chunks::<3>().0.iter().zip(mesh.item_ids()) {
        if *id == Some(3) && tri[0][8] == mesh::MAT_CABINET {
            for v in tri {
                min_x = min_x.min(v[0]);
                max_x = max_x.max(v[0]);
                min_y = min_y.min(v[1]);
                max_y = max_y.max(v[1]);
            }
        }
    }
    let expected = sph_core::planner::SUB_SIZE_M as f32;
    assert!(((max_x - min_x) - expected).abs() < 1e-3, "sub x span={}", max_x - min_x);
    assert!(((max_y - min_y) - expected).abs() < 1e-3, "sub y span={}", max_y - min_y);

    // Main speaker at 0° straight vs 30° toe-in changes its 3D cabinet X-extent.
    let main_x_span = |toe: f64| {
        let mut l = layout.clone();
        l.speakers[0].toe_deg = Some(toe);
        let mut m = Mesh::new(room, projection(room, false));
        interior::populate(&mut m, &l, &[]);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for (tri, id) in m.vertices.as_chunks::<3>().0.iter().zip(m.item_ids()) {
            if *id == Some(1) && tri[0][8] == mesh::MAT_CABINET {
                for v in tri {
                    lo = lo.min(v[0]);
                    hi = hi.max(v[0]);
                }
            }
        }
        hi - lo
    };
    let span_0 = main_x_span(0.0);
    let span_30 = main_x_span(30.0);
    assert!((span_0 - sph_core::planner::MAIN_WIDTH_M as f32).abs() < 1e-3, "span_0={span_0}");
    assert!(span_30 > span_0 + 0.08, "30° toe should widen X footprint: span_0={span_0}, span_30={span_30}");
}

#[test]
fn spatial_3d_bookshelf_and_tower_tilt_geometry_and_floor_clearance() {
    use sph_core::planner::SpeakerKind;
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut layout = Layout::preset(room, LayoutPreset::StereoSub);
    layout.speakers[0].toe_deg = Some(0.0);

    let cabinet_bounds = |lay: &Layout, item_id: usize| {
        let mut m = Mesh::new(room, projection(room, false));
        interior::populate(&mut m, lay, &[]);
        let (mut min_y, mut max_y, mut min_z, mut max_z) =
            (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
        for (tri, id) in m.vertices.as_chunks::<3>().0.iter().zip(m.item_ids()) {
            if *id == Some(item_id) && tri[0][8] == mesh::MAT_CABINET {
                for v in tri {
                    min_y = min_y.min(v[1]);
                    max_y = max_y.max(v[1]);
                    min_z = min_z.min(v[2]);
                    max_z = max_z.max(v[2]);
                }
            }
        }
        (max_y - min_y, min_z, max_z)
    };

    // Bookshelf: 0° level vs +20° tilt expands Y footprint and stays above floor.
    let mut b0 = layout.clone();
    b0.speakers[0].tilt_deg = Some(0.0);
    let (yspan_0, min_z_0, _) = cabinet_bounds(&b0, 1);

    let mut b20 = layout.clone();
    b20.speakers[0].tilt_deg = Some(20.0);
    let (yspan_20, min_z_20, _) = cabinet_bounds(&b20, 1);
    assert!(
        yspan_20 > yspan_0 + 0.08,
        "20° bookshelf tilt should widen Y projection: yspan_0={yspan_0}, yspan_20={yspan_20}"
    );
    assert!(min_z_0 > 0.5 && min_z_20 > 0.5, "bookshelf on stand should stay above floor");

    // Tower: +20° request clamps to +10°, tilts cleanly, and never sinks below floor z = 0.
    let mut t0 = layout.clone();
    t0.speakers[0].kind = SpeakerKind::Tower;
    t0.speakers[0].tilt_deg = Some(0.0);
    let (tyspan_0, tmin_z_0, _) = cabinet_bounds(&t0, 1);

    let mut t10 = t0.clone();
    t10.speakers[0].tilt_deg = Some(20.0);
    let (tyspan_10, tmin_z_10, _) = cabinet_bounds(&t10, 1);
    assert!(
        tyspan_10 > tyspan_0 + 0.10,
        "10° tower rake should widen Y projection: tyspan_0={tyspan_0}, tyspan_10={tyspan_10}"
    );
    assert!(
        tmin_z_0 >= -1e-5 && tmin_z_10 >= -1e-5,
        "tower must never clip below floor: z0={tmin_z_0}, z10={tmin_z_10}"
    );
}

#[test]
fn bed_180_rotates_headboard_and_pillows_and_door_has_no_floor_square() {
    use sph_core::planner::{ObjectKind, RoomObject};
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut lay0 = Layout::preset(room, LayoutPreset::Stereo);
    lay0.objects.clear();
    let bed0 = RoomObject::sized(ObjectKind::Bed, 1.4, 2.0, 1.6, 2.0);
    lay0.objects.push(bed0);
    let bed_item = 1 + lay0.speakers.len();

    let headboard_mean_y = |lay: &Layout| {
        let mut m = Mesh::new(lay.room, projection(lay.room, false));
        interior::populate(&mut m, lay, &[]);
        // Headboard rises above bed.height() (0.55 m): z > 0.65 m belongs exclusively to the headboard.
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for (tri, id) in m.vertices.as_chunks::<3>().0.iter().zip(m.item_ids()) {
            if *id == Some(bed_item) && tri.iter().any(|v| v[2] > 0.65) {
                for v in tri {
                    sum += v[1];
                    count += 1;
                }
            }
        }
        assert!(count > 0, "expected headboard vertices above 0.65 m");
        sum / count as f32
    };

    let y_front = headboard_mean_y(&lay0);
    let mut lay180 = lay0.clone();
    lay180.objects[0].facing = 2;
    let y_back = headboard_mean_y(&lay180);
    assert!(y_front < 2.3, "0° bed headboard should sit near front edge y=2.0: {y_front}");
    assert!(y_back > 3.7, "180° bed headboard should flip to back edge y=4.0: {y_back}");

    // Door with custom 2.3 m height: no solid wooden floor slab spanning the swing square, and slab reaches 2.3 m.
    let mut lay_door = Layout::preset(room, LayoutPreset::Stereo);
    lay_door.objects.clear();
    let mut door = RoomObject::sized(ObjectKind::Door, 0.0, 0.0, 0.9, 0.9);
    door.h = 2.3;
    lay_door.objects.push(door);
    let door_item = 1 + lay_door.speakers.len();
    let mut md = Mesh::new(room, projection(room, false));
    interior::populate(&mut md, &lay_door, &[]);
    let mut max_z = 0.0f32;
    for (tri, id) in md.vertices.as_chunks::<3>().0.iter().zip(md.item_ids()) {
        if *id == Some(door_item) {
            for v in tri {
                max_z = max_z.max(v[2]);
            }
            // Closed door wooden slab lies flush along front wall (y <= 0.08); no wooden mat out at y > 0.25.
            if tri[0][8] == mesh::MAT_WOOD {
                assert!(
                    tri.iter().all(|v| v[1] < 0.20),
                    "closed door should not draw a wooden floor square into the swing area: {tri:?}"
                );
            }
        }
    }
    assert!(max_z >= 2.29, "door slab should reach configured 2.3 m height: max_z={max_z}");

    // TV & TV console render at expected heights (TV elevated, console on floor).
    let mut lay_tv = Layout::preset(room, LayoutPreset::Stereo);
    lay_tv.objects.clear();
    lay_tv.objects.push(RoomObject::sized(ObjectKind::TvConsole, 1.4, 0.0, 1.6, 0.45));
    lay_tv.objects.push(RoomObject::sized(ObjectKind::Tv, 1.5, 0.0, 1.45, 0.08));
    let (c_lo, c_hi) = item_z_span(&lay_tv, false, 1 + lay_tv.speakers.len());
    let (t_lo, t_hi) = item_z_span(&lay_tv, false, 2 + lay_tv.speakers.len());
    assert!(c_lo <= 0.01 && (c_hi - 0.50).abs() < 0.02, "console z={c_lo}..{c_hi}");
    assert!((t_lo - 0.65).abs() < 0.02 && (t_hi - 1.47).abs() < 0.02, "tv z={t_lo}..{t_hi}");
}

fn pollster_block<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    fn clone(_: *const ()) -> RawWaker {
        RawWaker::new(std::ptr::null(), &VTABLE)
    }
    fn noop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

#[test]
fn a_ceiling_panel_is_drawn_where_it_hangs() {
    let mut layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    layout.objects = vec![RoomObject::ceiling_panel(ObjectKind::Panel10, 2.25, 3.0, true)];
    let item = object_item(&layout, 0);
    // Flush: from 10 cm under the ceiling up to it, in the 3D view and the Side view.
    for side in [false, true] {
        let (lo, hi) = item_z_span(&layout, side, item);
        assert!((lo - 2.5).abs() < 1e-4 && (hi - 2.6).abs() < 1e-4, "{lo} {hi}");
    }
    // Lowered by its air gap.
    layout.objects[0].air_gap = Some(0.2);
    for side in [false, true] {
        let (lo, hi) = item_z_span(&layout, side, item);
        assert!((lo - 2.3).abs() < 1e-4 && (hi - 2.4).abs() < 1e-4, "{lo} {hi}");
    }
    // Under a slanted ceiling it lies flat under the lowest point over it.
    layout.room = RoomDims::slanted(4.5, 6., 2.2, 3.0, sph_core::room::SlopeWall::Back);
    layout.objects[0].air_gap = None;
    let top = layout.room.min_ceiling_over_rect(1.95, 2.4, 2.55, 3.6) as f32;
    let (lo, hi) = item_z_span(&layout, true, item);
    assert!((hi - top).abs() < 1e-4 && (lo - (top - 0.10)).abs() < 1e-4, "{lo} {hi} {top}");
}

#[test]
fn a_panel_with_an_air_gap_is_drawn_off_its_wall() {
    let mut layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    layout.objects = vec![RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60)];
    let item = object_item(&layout, 0);
    // Lowest and highest x of the panel's own faces, in the 3D view and the Side view.
    let x_span = |layout: &Layout, side: bool| {
        let mut m = Mesh::new(layout.room, projection(layout.room, side));
        interior::populate(&mut m, layout, &[]);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for (tri, id) in m.vertices.as_chunks::<3>().0.iter().zip(m.item_ids()) {
            if *id == Some(item) && tri[0][8] == mesh::MAT_ACOUSTIC {
                for v in tri {
                    lo = lo.min(v[0]);
                    hi = hi.max(v[0]);
                }
            }
        }
        (lo, hi)
    };
    for side in [false, true] {
        let (lo, hi) = x_span(&layout, side);
        assert!(lo.abs() < 1e-4 && (hi - 0.10).abs() < 1e-4, "{lo} {hi}");
    }
    layout.objects[0].air_gap = Some(0.15);
    for side in [false, true] {
        let (lo, hi) = x_span(&layout, side);
        assert!((lo - 0.15).abs() < 1e-4 && (hi - 0.25).abs() < 1e-4, "{lo} {hi}");
    }
    // The same height above the floor as without the gap.
    let z = item_z_span(&layout, true, item);
    layout.objects[0].air_gap = None;
    assert_eq!(z, item_z_span(&layout, true, item));
}

fn floor_tris(m: &Mesh, material: f32) -> Vec<[mesh::Vertex; 3]> {
    m.vertices.as_chunks::<3>().0.iter().filter(|tri| tri[0][8] == material).copied().collect()
}

fn shell_with(room: RoomDims, covering: sph_core::floor_covering::FloorCovering, dark: bool) -> Mesh {
    let mut m = Mesh::new(room, projection(room, false));
    m.covering = covering;
    interior::shell(&mut m, &[], dark, None);
    m
}

#[test]
fn a_hard_floor_is_drawn_as_before() {
    use sph_core::floor_covering::FloorCovering;
    let room = RoomDims::new(4.5, 6., 2.6);
    for (dark, hex) in [(false, 0xe2cbae), (true, 0xac9176)] {
        // A mesh that was never told its covering has the hard floor.
        let mut plain = Mesh::new(room, projection(room, false));
        interior::shell(&mut plain, &[], dark, None);
        let hard = shell_with(room, FloorCovering::Hard, dark);
        assert_eq!(plain.vertices, hard.vertices);
        assert_eq!(interior::floor_colour(FloorCovering::Hard, dark), rgb(hex));
        // The one floor rectangle: two plank triangles at z = 0 in the wood tone.
        let [r, g, b] = rgb(hex).to_array();
        let corner = |x: f32, y: f32, u: f32, v: f32| [x, y, 0., r, g, b, u, v, 1.];
        let (p0, p1) = (corner(0., 0., -1., -1.), corner(4.5, 0., 1., -1.));
        let (p2, p3) = (corner(4.5, 6., 1., 1.), corner(0., 6., -1., 1.));
        assert_eq!(floor_tris(&hard, mesh::MAT_FLOOR), [[p0, p1, p2], [p0, p2, p3]]);
        assert!(floor_tris(&hard, mesh::MAT_CARPET).is_empty());
        // A layout saved before floor coverings has the hard floor.
        let old: Layout = serde_json::from_str("{}").unwrap();
        assert_eq!(shell_with(room, old.floor_covering, dark).vertices, plain.vertices);
    }
    // The pile depth follows the order of the chooser.
    let piles = FloorCovering::ALL.map(mesh::pile);
    assert_eq!(piles, [0., 1., 2., 3.]);
}

#[test]
fn a_carpeted_floor_is_drawn_as_carpet_over_the_same_outline() {
    use sph_core::floor_covering::FloorCovering;
    use sph_core::room::{Bay, SlopeWall};
    let irregular = |footprint| RoomDims { footprint, ..RoomDims::double_gable(5., 6., 2.2, 3.8, 1.3) };
    let rooms = [
        (RoomDims::new(4.5, 6., 2.6), Some(27.)),
        (irregular(Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2., cut_length: 1. }), Some(28.)),
        (
            irregular(Footprint::UShape { side: SlopeWall::Back, notch_width: 2., notch_depth: 1., notch_offset: 0.3 }),
            Some(28.),
        ),
        (RoomDims::new(4.5, 6.6, 2.4).with_bay(Some(Bay::new(SlopeWall::Back))).normalized(), None),
    ];
    for (room, area) in rooms {
        for dark in [false, true] {
            let hard = shell_with(room, FloorCovering::Hard, dark);
            let planks = floor_tris(&hard, mesh::MAT_FLOOR);
            assert!(!planks.is_empty());
            let mut tints = vec![interior::floor_colour(FloorCovering::Hard, dark)];
            for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
                let m = shell_with(room, covering, dark);
                let carpet = floor_tris(&m, mesh::MAT_CARPET);
                assert!(floor_tris(&m, mesh::MAT_FLOOR).is_empty());
                assert_eq!(carpet.len(), planks.len());
                let tint = interior::floor_colour(covering, dark);
                let pile = mesh::pile(covering);
                let mut covered = 0.;
                for (tri, plank) in carpet.iter().zip(&planks) {
                    for (v, p) in tri.iter().zip(plank) {
                        // The same place as the planks, the carpet's colour, the pile depth.
                        assert_eq!(v[..3], p[..3]);
                        assert_eq!(v[3..6], tint.to_array());
                        assert_eq!(v[6..8], [pile, 0.]);
                    }
                    let [a, b, c] = [0, 1, 2].map(|i| vec2(tri[i][0], tri[i][1]));
                    let mid = (a + b + c) / 3.;
                    assert!(room.contains_xy(mid.x as f64, mid.y as f64));
                    covered += (b - a).perp_dot(c - a).abs() * 0.5;
                }
                if let Some(area) = area {
                    assert!((covered - area).abs() < 0.001, "{covered}");
                }
                // Nothing but the floor differs from the room with a hard floor.
                assert_eq!(m.vertices.len(), hard.vertices.len());
                for (v, h) in m.vertices.iter().zip(&hard.vertices) {
                    assert!(v == h || (v[8] == mesh::MAT_CARPET && h[8] == mesh::MAT_FLOOR));
                }
                // A neutral grey, about as light as the wood, a little darker for a deeper pile.
                let wood = tints[0];
                assert!(tint.max_element() - tint.min_element() < 0.04);
                assert!(wood.max_element() - wood.min_element() > 0.2);
                let light = |c: Vec3| c.dot(vec3(0.2126, 0.7152, 0.0722));
                assert!((light(tint) - light(wood)).abs() < 0.06);
                assert!(tints[1..].iter().all(|&t| light(t) > light(tint) + 0.01));
                assert!(tint.cmple(Vec3::ONE).all());
                tints.push(tint);
            }
        }
    }
}

#[test]
fn a_rug_on_a_carpeted_floor_is_still_drawn_as_a_rug() {
    use sph_core::floor_covering::FloorCovering;
    let mut layout = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    layout.objects = vec![RoomObject::sized(ObjectKind::Rug, 1.2, 2., 2., 1.5)];
    assert!(layout.set_floor_covering(FloorCovering::Carpet));
    let item = object_item(&layout, 0);
    let mut m = Mesh::new(layout.room, projection(layout.room, false));
    m.covering = layout.floor_covering;
    interior::shell(&mut m, &layout.objects, false, None);
    interior::populate(&mut m, &layout, &[]);
    assert!(floor_tris(&m, mesh::MAT_FLOOR).is_empty());
    assert!(floor_tris(&m, mesh::MAT_CARPET).iter().flatten().all(|v| v[2] == 0.));
    let rug: Vec<_> = m
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .zip(m.item_ids())
        .filter(|(tri, id)| tri[0][8] == mesh::MAT_RUG && **id == Some(item))
        .map(|(tri, _)| *tri)
        .collect();
    // Its top lies above the carpet, inside its own outline, and can be told from the carpet.
    let top: Vec<_> = rug.iter().filter(|tri| tri.iter().all(|v| v[2] > 0.01)).collect();
    assert_eq!(top.len(), 2);
    for v in top.iter().flat_map(|tri| tri.iter()) {
        assert!(v[0] >= 1.2 - 1e-4 && v[0] <= 3.2 + 1e-4 && v[1] >= 2. - 1e-4 && v[1] <= 3.5 + 1e-4);
        // In both themes, on each of the three carpets. The rug's colour does not follow the theme.
        for dark in [false, true] {
            for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
                let carpet = interior::floor_colour(covering, dark);
                assert!(vec3(v[3], v[4], v[5]).distance(carpet) > 0.1, "{covering:?} dark {dark}");
            }
        }
    }
    // A click on the rug picks the rug, a click beside it the floor (nothing).
    assert_eq!(m.pick(m.projection.screen(vec3(1.4, 3.3, 0.014)).truncate()), Some(item));
    assert_eq!(m.pick(m.projection.screen(vec3(0.6, 3.3, 0.)).truncate()), None);
}

#[test]
fn a_new_floor_covering_redraws_the_scene_with_the_new_floor() {
    use sph_core::floor_covering::FloorCovering;
    let scene = |layout: &Layout, mode: i32| Scene {
        layout: layout.clone(),
        selected: Vec::new(),
        dark: false,
        imperial: false,
        mode,
        side_wall: SlopeWall::Right,
        layer: 0,
        size: vec2(850., 460.),
        dpi: 1.,
        camera: Camera::default(),
        horiz_map: Image::default(),
        vert_map: Image::default(),
        surface_map_mode: 0.,
        side_slice: None,
        slice_z: None,
        slice_x: None,
        volume: None,
        volume_phase_bits: 0,
        ray: None,
        blocked: false,
        pending: false,
    };
    let hard = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::Stereo);
    // The same scene is not drawn again; a scene that differs only in the covering is.
    assert!(scene(&hard, 1) == scene(&hard, 1));
    assert_eq!(floor_tris(&scene(&hard, 1).mesh(), mesh::MAT_FLOOR).len(), 2);
    for covering in [FloorCovering::ThinCarpet, FloorCovering::Carpet, FloorCovering::CarpetOnUnderlay] {
        let mut layout = hard.clone();
        assert!(layout.set_floor_covering(covering));
        assert!(scene(&layout, 1) != scene(&hard, 1));
        let m = scene(&layout, 1).mesh();
        assert!(floor_tris(&m, mesh::MAT_FLOOR).is_empty());
        let carpet = floor_tris(&m, mesh::MAT_CARPET);
        assert_eq!(carpet.len(), 2);
        assert!(carpet.iter().flatten().all(|v| v[6] == mesh::pile(covering)));
        // Back to the hard floor: the planks again.
        assert!(layout.set_floor_covering(FloorCovering::Hard));
        assert!(scene(&layout, 1) == scene(&hard, 1));
        assert_eq!(scene(&layout, 1).mesh().vertices, scene(&hard, 1).mesh().vertices);
    }
    // The side view looks along the floor: its surface covers no pixels there, whatever it is.
    let mut carpeted = hard.clone();
    carpeted.set_floor_covering(FloorCovering::Carpet);
    for layout in [&hard, &carpeted] {
        let m = scene(layout, 2).mesh();
        let floor = [floor_tris(&m, mesh::MAT_FLOOR), floor_tris(&m, mesh::MAT_CARPET)].concat();
        assert_eq!(floor.len(), 2);
        for tri in floor {
            let [a, b, c] = tri.map(|v| m.projection.screen(vec3(v[0], v[1], v[2])).truncate());
            assert!((b - a).perp_dot(c - a).abs() < 1e-3);
        }
    }
}

/// The slice maps and the standing-wave volume are kept by what they read: not (for the bass
/// maps) the floor covering, and still everything else.
#[test]
fn slice_maps_are_kept_across_edits_they_do_not_read() {
    use sph_core::floor_covering::FloorCovering;
    let mut base = Layout::preset(RoomDims::new(4.5, 6., 2.6), LayoutPreset::StereoSub);
    base.objects.push(RoomObject::sized(ObjectKind::Door, 0.0, 2.0, 0.9, 0.9));
    let mut carpet = base.clone();
    carpet.set_floor_covering(FloorCovering::Carpet);
    let mut open = base.clone();
    open.objects[0].open = true;

    let freq = MapKind::Frequency { hz: 50.0 };
    assert!(horiz_map::same_key(&base, &carpet, freq, 1.6));
    assert!(side_map::same_key(&base, &carpet, freq, 1.2));
    assert!(!horiz_map::same_key(&base, &open, freq, 1.6) && !side_map::same_key(&base, &open, freq, 1.2));
    assert!(wave_vol::same_key(&base, &carpet, 50.0));
    assert!(!wave_vol::same_key(&base, &open, 50.0));
    // Seat, Speaker, and Clarity all read the covering (via early-reflection scoring).
    for kind in [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Clarity] {
        assert!(!horiz_map::same_key(&base, &carpet, kind, 1.6), "{kind:?}");
        assert!(!side_map::same_key(&base, &carpet, kind, 1.2), "{kind:?}");
        assert!(!horiz_map::same_key(&base, &open, kind, 1.6) && !side_map::same_key(&base, &open, kind, 1.2));
    }
}

#[test]
fn planner_heatmap_timer_only_runs_when_visible() {
    let layout = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
    let kind = MapKind::Frequency { hz: 60.0 };
    let map_layer = 4;

    // 2D Plan view displays Planner.heatmap.
    assert!(uses_planner_heatmap_for_state(0, 0, map_layer, 0, -1.0, &layout, kind));
    // 3D view on non-Map layers (Room/Ceiling/Floor/Wall) does not display any heatmap.
    assert!(!uses_planner_heatmap_for_state(1, 0, map_layer, 0, -1.0, &layout, kind));
    assert!(!uses_planner_heatmap_for_state(1, 1, map_layer, 0, -1.0, &layout, kind));
    // 3D Floor projection displays Planner.heatmap.
    assert!(uses_planner_heatmap_for_state(1, map_layer, map_layer, 0, -1.0, &layout, kind));
    // 3D Slices uses Planner.heatmap when Z is auto or matches default seat Z, not at custom Z.
    assert!(uses_planner_heatmap_for_state(1, map_layer, map_layer, 1, -1.0, &layout, kind));
    assert!(uses_planner_heatmap_for_state(1, map_layer, map_layer, 1, layout.seat.z, &layout, kind));
    assert!(!uses_planner_heatmap_for_state(1, map_layer, map_layer, 1, 2.1, &layout, kind));
    // 3D Volumetric Waves and Side view have their own renderers and do not use Planner.heatmap.
    assert!(!uses_planner_heatmap_for_state(1, map_layer, map_layer, 2, -1.0, &layout, kind));
    assert!(!uses_planner_heatmap_for_state(2, map_layer, map_layer, 0, -1.0, &layout, kind));
}

#[test]
fn cache_keys_track_seat_when_active_sub_depends_on_it() {
    let mut base = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
    base.sub_use_delay = false;
    base.auto_align_subs = true;
    let mut moved = base.clone();
    moved.seat.y += 0.4;
    assert!(!wave_vol::same_key(&base, &moved, 50.0));
    assert!(!horiz_map::same_key(&base, &moved, MapKind::Seat, 1.1));
    assert!(!side_map::same_key(&base, &moved, MapKind::Seat, 2.25));
}

#[test]
fn side_view_supports_all_four_walls_with_matching_drag_and_orientation() {
    let room = RoomDims::new(4.5, 6.0, 2.6);
    let at = vec3(2.0, 3.0, 1.0);
    let movement = vec2(42., -30.);
    let cam = Camera { zoom: 1.4, pan: vec2(25., -18.), ..Default::default() };
    let size = vec2(850., 460.);

    // UI order: 0 Left, 1 Right, 2 Front, 3 Back.
    assert_eq!(mesh::side_wall_from_ui(0), SlopeWall::Left);
    assert_eq!(mesh::side_wall_from_ui(1), SlopeWall::Right);
    assert_eq!(mesh::side_wall_from_ui(2), SlopeWall::Front);
    assert_eq!(mesh::side_wall_from_ui(3), SlopeWall::Back);
    assert_eq!(mesh::side_axis(SlopeWall::Left), SideAxis::X);
    assert_eq!(mesh::side_axis(SlopeWall::Right), SideAxis::X);
    assert_eq!(mesh::side_axis(SlopeWall::Front), SideAxis::Y);
    assert_eq!(mesh::side_axis(SlopeWall::Back), SideAxis::Y);

    let cases = [
        // (wall, left_pt, right_pt, expected_toward, fixed_zero_axis_is_x)
        (SlopeWall::Left, vec3(0., 6., 1.), vec3(0., 0., 1.), vec3(1., 0., 0.), true),
        (SlopeWall::Right, vec3(4.5, 0., 1.), vec3(4.5, 6., 1.), vec3(-1., 0., 0.), true),
        (SlopeWall::Front, vec3(0., 0., 1.), vec3(4.5, 0., 1.), vec3(0., 1., 0.), false),
        (SlopeWall::Back, vec3(4.5, 6., 1.), vec3(0., 6., 1.), vec3(0., -1., 0.), false),
    ];
    for (wall, left_pt, right_pt, expected_toward, zero_x) in cases {
        let p = Projection::new_side(room, size, cam, wall);
        assert!(p.toward.distance(expected_toward) < 1e-5, "{wall:?}: toward={:?}", p.toward);
        assert!(p.screen(left_pt).x < p.screen(right_pt).x, "{wall:?}: expected {left_pt:?} left of {right_pt:?}");
        let delta = p.delta(movement, false);
        let actual = p.screen(at + delta) - p.screen(at);
        assert!(actual.truncate().distance(movement) < 0.001, "{wall:?}: drag round-trip failed");
        assert_eq!(if zero_x { delta.x } else { delta.y }, 0., "{wall:?}: unexpected depth motion");
    }
}

#[test]
fn side_slice_mesh_places_wall_backdrop_and_clips_on_all_four_walls() {
    let shaped = RoomDims {
        footprint: Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2.0, cut_length: 2.0 },
        ..RoomDims::double_gable(5.0, 6.0, 2.0, 3.4, 1.5)
    };
    let size = vec2(850., 460.);

    // Right wall (X = 5 in front wing, clipped out of y > 4 at x_slice = 3.5).
    let mut mr = Mesh::new(shaped, Projection::new_side(shaped, size, Camera::default(), SlopeWall::Right));
    interior::shell(&mut mr, &[], false, Some(3.5));
    let right_tris: Vec<_> =
        mr.vertices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == mesh::MAT_SIDE_SLICE).collect();
    assert!(!right_tris.is_empty());
    assert!(right_tris.iter().flat_map(|t| t.iter()).all(|v| v[1] <= 4.001 && (v[0] - 4.996).abs() < 0.01));

    // Left wall (X = 0, facing +X).
    let mut ml = Mesh::new(shaped, Projection::new_side(shaped, size, Camera::default(), SlopeWall::Left));
    interior::shell(&mut ml, &[], false, Some(1.5));
    let left_tris: Vec<_> = ml.vertices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == mesh::MAT_SIDE_SLICE).collect();
    assert!(!left_tris.is_empty());
    assert!(left_tris.iter().flat_map(|t| t.iter()).all(|v| (v[0] - 0.004).abs() < 0.01));

    // Front wall (Y = 0, facing +Y) at y_slice = 4.5 (clipped out of BackRight cutout x > 3).
    let mut mf = Mesh::new(shaped, Projection::new_side(shaped, size, Camera::default(), SlopeWall::Front));
    interior::shell(&mut mf, &[], false, Some(4.5));
    let front_tris: Vec<_> =
        mf.vertices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == mesh::MAT_SIDE_SLICE).collect();
    assert!(!front_tris.is_empty());
    assert!(front_tris.iter().flat_map(|t| t.iter()).all(|v| v[0] <= 3.001 && (v[1] - 0.004).abs() < 0.01));

    // Back wall (Y = 6, facing -Y) at y_slice = 4.5 (clipped out of BackRight cutout x > 3).
    let mut mb = Mesh::new(shaped, Projection::new_side(shaped, size, Camera::default(), SlopeWall::Back));
    interior::shell(&mut mb, &[], false, Some(4.5));
    let back_tris: Vec<_> = mb.vertices.as_chunks::<3>().0.iter().filter(|t| t[0][8] == mesh::MAT_SIDE_SLICE).collect();
    assert!(!back_tris.is_empty());
    assert!(back_tris.iter().flat_map(|t| t.iter()).all(|v| v[0] <= 3.001 && (v[1] - 5.996).abs() < 0.01));
}

#[test]
fn side_map_key_distinguishes_axis_and_ignores_unused_seat_coordinate() {
    let base = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
    assert!(!side_map::same_key_on_axis(&base, &base, MapKind::Seat, SideAxis::X, SideAxis::Y, 2.25));
    let mut moved_x = base.clone();
    moved_x.seat.x += 0.3;
    let mut moved_y = base.clone();
    moved_y.seat.y += 0.3;
    // On X-slice (Left/Right view), seat.y does not affect the key; seat.x does.
    assert!(side_map::same_key_on_axis(&base, &moved_y, MapKind::Seat, SideAxis::X, SideAxis::X, 2.25));
    assert!(!side_map::same_key_on_axis(&base, &moved_x, MapKind::Seat, SideAxis::X, SideAxis::X, 2.25));
    // On Y-slice (Front/Back view), seat.x does not affect the key; seat.y does.
    assert!(side_map::same_key_on_axis(&base, &moved_x, MapKind::Seat, SideAxis::Y, SideAxis::Y, 3.0));
    assert!(!side_map::same_key_on_axis(&base, &moved_y, MapKind::Seat, SideAxis::Y, SideAxis::Y, 3.0));
}

#[test]
fn interior_wall_renders_with_wall_material_to_full_ceiling_height() {
    let room = RoomDims::new(6.0, 7.0, 3.1).with_footprint(Footprint::LShape {
        corner: CutoutCorner::FrontLeft,
        cut_width: 2.0,
        cut_length: 3.0,
    });
    let mut lay = Layout::preset(room, LayoutPreset::Stereo);
    lay.objects.push(RoomObject::sized(ObjectKind::Wall, 1.94, 3.1, 0.12, 1.6));
    let mut m = Mesh::new(room, projection(room, false));
    m.dark = true;
    interior::populate(&mut m, &lay, &[]);
    let wall_id = Some(super::super::object_item(&lay, 0));
    let max_z = m
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .zip(m.item_ids())
        .filter(|(tri, id)| **id == wall_id && tri[0][8] == mesh::MAT_WALL)
        .flat_map(|(tri, _)| tri.iter())
        .map(|v| v[2])
        .fold(0.0_f32, f32::max);
    assert!((max_z - 3.1).abs() < 1e-3, "expected full 3.1 m interior wall height, got {max_z}");
}
