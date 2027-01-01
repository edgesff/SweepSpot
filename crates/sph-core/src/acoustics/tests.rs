use super::trace::{dir_power, RAYS_LOST, RAY_ENDS};
use super::*;
use crate::channels::Role;
use crate::planner::LayoutPreset;
use crate::planner::{Layout, Mount, Panel, PlannedSpeaker, TipKind};
use std::f64::consts::PI;
use std::sync::atomic::AtomicBool;

fn stereo(live: Liveliness) -> Layout {
    let mut l = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
    l.rt60_s = live.rt60_s();
    l
}

#[test]
fn schroeder_frequency_uses_the_reverb_where_the_modes_overlap() {
    let flat = schroeder_frequency(&[0.5; NB], 50.0);
    assert!((flat - 2000.0 * (0.5f64 / 50.0).sqrt()).abs() < 0.01, "{flat}");
    let rt = [0.3, 0.4, 0.8, 0.9, 0.9, 0.8];
    let f = schroeder_frequency(&rt, 50.0);
    let t_mid = mid(&rt);
    assert!(f < 2000.0 * (t_mid / 50.0).sqrt() - 30.0, "{f}");
    let x = (f / BANDS_HZ[0]).log2();
    let i = x.floor() as usize;
    let t = rt[i] + (rt[i + 1] - rt[i]) * (x - i as f64);
    assert!((f - 2000.0 * (t / 50.0).sqrt()).abs() < 0.5, "{f} vs T {t}");
}

fn run(l: &Layout) -> Acoustics {
    simulate(l, &SimOptions { rays: 8000, ..SimOptions::default() }, &AtomicBool::new(false)).expect("not cancelled")
}

#[test]
fn ray_box_and_clip() {
    let (lo, hi) = ([1.0, 1.0, 0.0], [2.0, 2.0, 1.0]);
    let (t0, ax, t1) = ray_box([0.0, 1.5, 0.5], [1.0, 0.0, 0.0], lo, hi).unwrap();
    assert!((t0 - 1.0).abs() < 1e-12 && ax == 0 && (t1 - 2.0).abs() < 1e-12);
    assert!(ray_box([0.0, 1.5, 1.5], [1.0, 0.0, 0.0], lo, hi).is_none());
    let (u0, u1) = clip_2d([0.0, 1.5, 0.0], [4.0, 1.5, 0.0], lo, hi).unwrap();
    assert!((u0 - 0.25).abs() < 1e-12 && (u1 - 0.5).abs() < 1e-12);
    assert!(clip_2d([0.0, 0.0, 0.0], [4.0, 0.5, 0.0], lo, hi).is_none());
}

#[test]
fn the_nearest_point_of_a_turned_box_is_on_it_and_nearer_than_any_other() {
    let (lo, hi, yaw) = ([1.0, 2.0, 0.5], [1.2, 3.0, 1.5], 30.0_f64.to_radians());
    // The middle of its long face, 1 m out along the face's normal.
    let (s, c) = yaw.sin_cos();
    let p = [1.1 + 1.1 * c, 2.5 + 1.1 * s, 1.0];
    let near = obb::obb_nearest(p, lo, hi, yaw);
    assert!((dist(p, near) - 1.0).abs() < 1e-9, "{near:?}");
    // From other places, against a grid of the points of the box.
    let at = |i: usize, n: usize, k: usize| lo[k] + (hi[k] - lo[k]) * i as f64 / n as f64;
    for p in [[3.0, 1.0, 2.5], [0.0, 2.0, 0.0], [1.5, 4.5, 1.0], [1.1, 2.5, 1.9]] {
        let n = 20;
        let on_grid =
            (0..=n).flat_map(|i| (0..=n).flat_map(move |j| (0..=n).map(move |k| (i, j, k)))).map(|(i, j, k)| {
                let (x, y) = (at(i, n, 0) - 1.1, at(j, n, 1) - 2.5);
                dist(p, [1.1 + x * c - y * s, 2.5 + x * s + y * c, at(k, n, 2)])
            });
        let (best, got) = (on_grid.fold(f64::MAX, f64::min), dist(p, obb::obb_nearest(p, lo, hi, yaw)));
        assert!(got <= best + 1e-9 && got > best - 0.03, "{p:?}: {got} {best}");
    }
    assert!(dist([1.1, 2.5, 1.0], obb::obb_nearest([1.1, 2.5, 1.0], lo, hi, yaw)) < 1e-12);
}

#[test]
fn typed_scattering_reaches_ceiling_panels_and_panels_with_an_air_gap() {
    use crate::panel_type::PanelType;
    let mut l = stereo(Liveliness::Bare);
    let scattering = [0.1, 0.2, 0.4, 0.7, 0.8, 0.6];
    l.panel_types = vec![PanelType { scattering: scattering.map(Some), ..PanelType::new(1, "Diffuser", [0.2; NB]) }];
    let wall = RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60);
    l.objects = vec![
        RoomObject { panel_type: Some(1), ..RoomObject::ceiling_panel(ObjectKind::Panel10, 2.2, 3.0, true) },
        RoomObject { panel_type: Some(1), air_gap: Some(0.10), ..wall },
    ];
    let scene = Scene::new(&l);
    assert_eq!(scene.obstacles.len(), 2);
    assert!(scene.obstacles.iter().all(|o| o.mat.scattering == scattering));
}

#[test]
fn barrier_loss_grows_with_frequency_and_detour() {
    assert_eq!(barrier_loss_db(0.0, 1000.0), 0.0);
    let lo = barrier_loss_db(0.1, 125.0);
    let hi = barrier_loss_db(0.1, 4000.0);
    assert!(lo > 4.0 && lo < 10.0, "{lo}");
    assert!(hi > lo + 8.0, "{hi}");
    assert!(barrier_loss_db(0.5, 4000.0) >= hi);
    assert!(barrier_loss_db(10.0, 4000.0) <= MAX_SHADOW_DB);
}

#[test]
fn ray_traced_decay_agrees_with_eyring_and_is_deterministic() {
    let l = stereo(Liveliness::Furnished);
    let a = run(&l);
    assert_eq!(a.speakers.len(), 2);
    for b in 0..NB {
        let ratio = a.rt60[b] / a.eyring[b];
        assert!((0.75..1.3).contains(&ratio), "band {b}: traced {:.3} s, Eyring {:.3} s", a.rt60[b], a.eyring[b]);
    }
    assert_eq!(a, run(&l), "same layout, same result");
    assert!((0..NB).all(|b| a.sabine[b] >= a.eyring[b]));
}

#[test]
fn direct_to_reverberant_matches_diffuse_field_theory() {
    let l = stereo(Liveliness::Furnished);
    let a = run(&l);
    let scene = Scene::new(&l);
    let (parts, s) = scene.absorption();
    for b in [2usize, 3] {
        let total: f64 = parts.iter().map(|(_, a)| a[b]).sum();
        let alpha = (total / s).min(0.9);
        let r_const = total / (1.0 - alpha);
        let q = dir_power(0.0)[b] / dir_mean()[b];
        for sp in &a.speakers {
            let theory = db(q * r_const / (16.0 * PI * sp.distance_m.powi(2)));
            assert!(
                (sp.dr_db[b] - theory).abs() < 3.0,
                "band {b}: traced {:.1} dB, theory {theory:.1} dB",
                sp.dr_db[b]
            );
        }
    }
}

#[test]
fn a_rug_shortens_the_treble_reverb_not_the_bass() {
    let bare = stereo(Liveliness::Bare);
    let mut rug = bare.clone();
    rug.objects.push(RoomObject::sized(ObjectKind::Rug, 0.5, 0.5, 3.5, 4.0));
    let (a0, a1) = (run(&bare), run(&rug));
    assert!(a1.rt60[B4K] < 0.8 * a0.rt60[B4K], "4 kHz {:.2} → {:.2}", a0.rt60[B4K], a1.rt60[B4K]);
    let bass = (a1.eyring[0] - a0.eyring[0]).abs() / a0.eyring[0];
    assert!(bass < 0.05, "125 Hz changed {:.0} %", bass * 100.0);
    assert!(a1.eyring[B4K] < a0.eyring[B4K]);
}

#[test]
fn floor_bounce_landing_on_a_rug_is_softened_in_the_treble() {
    let bare = stereo(Liveliness::Furnished);
    let mut rug = bare.clone();
    rug.objects.push(RoomObject::sized(ObjectKind::Rug, 0.25, 0.5, 4.0, 3.5));
    let floor = |a: &Acoustics| {
        a.speakers[0].reflections.iter().find(|r| r.surface == Surface::Floor).cloned().expect("floor bounce")
    };
    let (f0, f1) = (floor(&run(&bare)), floor(&run(&rug)));
    assert_eq!(f0.material, "Floor");
    assert_eq!(f1.material, "Rug");
    assert!((f0.delay_ms - f1.delay_ms).abs() < 1e-9);
    assert!(f1.level_db[B2K] < f0.level_db[B2K] - 3.0, "{:.1} vs {:.1}", f1.level_db[B2K], f0.level_db[B2K]);
    assert!((f1.level_db[0] - f0.level_db[0]).abs() < 1.0);
}

#[test]
fn desk_top_reflection_has_the_image_source_delay() {
    let mut l = stereo(Liveliness::Furnished);
    let (s, r) = (l.speakers[0].pos, l.seat);
    let (cx, cy) = (0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
    l.objects.push(RoomObject::new(ObjectKind::Desk, cx, cy));
    let a = run(&l);
    let sp = &a.speakers[0];
    assert!(sp.blocked_by.is_empty(), "the desk top is below the line");
    let top = sp
        .reflections
        .iter()
        .find(|x| x.surface == Surface::Object { index: 0, top: true })
        .expect("desk-top reflection");
    let image = Point3::new(s.x, s.y, 2.0 * 0.75 - s.z);
    let want = (image.dist(&r) - s.dist(&r)) / C * 1000.0;
    assert!((top.delay_ms - want).abs() < 1e-6, "{} vs {want}", top.delay_ms);
    assert!((top.point.z - 0.75).abs() < 1e-9);
    assert!(top.level_db[B2K] > -10.0, "a hard top close to the path is strong: {:.1}", top.level_db[B2K]);
    assert!(a.tips.iter().any(|t| t.text.contains("desk top")), "{:?}", a.tips);
}

#[test]
fn a_tall_cabinet_in_the_way_shadows_the_treble() {
    let mut l = stereo(Liveliness::Furnished);
    let (s, r) = (l.speakers[0].pos, l.seat);
    let (cx, cy) = (0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
    let free = run(&l);
    l.objects.push(RoomObject { h: 1.6, ..RoomObject::new(ObjectKind::Cabinet, cx, cy) });
    let a = run(&l);
    let sp = &a.speakers[0];
    assert_eq!(sp.blocked_by, vec![0]);
    assert!(sp.shadow_db[B4K] > 12.0, "{:?}", sp.shadow_db);
    assert!(sp.shadow_db[0] < sp.shadow_db[B4K] - 5.0, "bass bends round: {:?}", sp.shadow_db);
    assert!(sp.dr_db[B4K] < free.speakers[0].dr_db[B4K] - 8.0);
    assert!(a.speakers[1].blocked_by.is_empty(), "the right speaker sees the seat");
    assert!(a.tips[0].text.contains("cabinet") && a.tips[0].text.contains("Left"), "{:?}", a.tips[0]);
    assert!(sp.clear_below_m[0] > 0.8 && sp.clear_below_m[0] < 1.1, "{:?}", sp.clear_below_m);
    l.objects[0].h = 0.5;
    assert!(run(&l).speakers[0].blocked_by.is_empty());
}

#[test]
fn soft_furniture_and_treatment_shorten_the_reverb() {
    let bare = stereo(Liveliness::Bare);
    let mut furnished = bare.clone();
    let f = furnished.facing();
    furnished.objects.push(RoomObject::new(ObjectKind::Sofa, bare.seat.x - 0.15 * f.0, bare.seat.y - 0.15 * f.1));
    furnished.objects.push(RoomObject::new(ObjectKind::Bed, 1.0, 5.0));
    let (a0, a1) = (run(&bare), run(&furnished));
    assert!(a1.rt_mid() < 0.75 * a0.rt_mid(), "{:.2} → {:.2}", a0.rt_mid(), a1.rt_mid());
    assert!(mid(&a1.c50) > mid(&a0.c50));
    let names: Vec<&str> = a1.absorption.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"Sofa") && names.contains(&"Bed"), "{names:?}");
    assert!(a1.speakers.iter().all(|s| s.blocked_by.is_empty()));
    assert!(a0.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("lively")), "{:?}", a0.tips);
}

#[test]
fn clarity_map_falls_with_distance_shows_shadows_and_matches_the_rays_at_the_seat() {
    let mut l = stereo(Liveliness::Furnished);
    let room = safe_room(l.room);
    let xs: Vec<f64> = (0..18).map(|i| (i as f64 + 0.5) * room.width / 18.0).collect();
    let ys: Vec<f64> = (0..24).map(|j| (j as f64 + 0.5) * room.length / 24.0).collect();
    let (v, at_seat) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
    assert_eq!(v.len(), xs.len() * ys.len());
    assert!(v.iter().all(|c| c.is_finite()));
    let row = |j: usize| v[j * xs.len()..(j + 1) * xs.len()].iter().sum::<f64>() / xs.len() as f64;
    assert!(row(2) > row(5) && row(5) > row(22), "r2={:.1}, r5={:.1}, r22={:.1}", row(2), row(5), row(22));
    assert!(row(2) > row(22) + 2.5, "near-front {:.1} dB, back {:.1} dB", row(2), row(22));
    assert!(row(5) > row(22) + 2.0, "front {:.1} dB, back {:.1} dB", row(5), row(22));
    let traced = mid(&run(&l).c50);
    assert!((at_seat - traced).abs() < 3.0, "map {at_seat:.1} dB, rays {traced:.1} dB");
    l.speakers.truncate(1);
    let (v, _) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
    let s = l.speakers[0].pos;
    l.objects.push(RoomObject { h: 1.8, ..RoomObject::new(ObjectKind::Cabinet, s.x, s.y + 0.8) });
    let (v2, _) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
    let cell = |x: f64, y: f64| {
        let i = xs.iter().position(|&c| (c - x).abs() <= 0.5 * room.width / 18.0 + 1e-9).unwrap();
        let j = ys.iter().position(|&c| (c - y).abs() <= 0.5 * room.length / 24.0 + 1e-9).unwrap();
        j * xs.len() + i
    };
    let behind = cell(s.x, s.y + 2.0);
    assert!(v2[behind] < v[behind] - 0.5, "{:.1} → {:.1}", v[behind], v2[behind]);
    assert!(v2[cell(s.x, s.y + 0.8)].is_nan());
    let far_side = cell(room.width - s.x, s.y + 2.0);
    assert!((v2[far_side] - v[far_side]).abs() < 0.3);
    assert!(clarity_map(&l, &xs, &ys, &AtomicBool::new(true)).is_none());
}

#[test]
fn subwoofers_are_left_out_and_cancel_stops_it() {
    let mut l = stereo(Liveliness::Furnished);
    l.speakers.push(PlannedSpeaker::new(Role::Sub, Point3::new(2.0, 0.4, 0.3)));
    let a = run(&l);
    assert_eq!(a.speakers.iter().map(|s| s.speaker).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(a.echogram.len(), ECHO_MS);
    assert!(a.echogram[0] > -0.5 && a.echogram[0] < 3.0, "direct sound at 0 dB: {}", a.echogram[0]);
    assert!(simulate(&l, &SimOptions::default(), &AtomicBool::new(true)).is_none());
    l.speakers.clear();
    let a = run(&l);
    assert!(a.speakers.is_empty() && a.tips.is_empty() && a.rt60 == a.eyring);
}

#[test]
fn slanted_and_gable_ceilings_trace_cleanly_and_shift_ceiling_reflection() {
    use crate::room::{RidgeAxis, SlopeWall};
    let flat = stereo(Liveliness::Furnished);
    let mut sloped = flat.clone();
    sloped.room = RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Back);
    let a_flat = run(&flat);
    let a_sloped = run(&sloped);
    assert!((a_flat.volume_m3 - a_sloped.volume_m3).abs() < 1e-9);
    assert!(a_sloped.surface_m2 > a_flat.surface_m2 + 0.1);
    for b in 0..NB {
        let ratio = a_sloped.rt60[b] / a_sloped.eyring[b];
        assert!(
            (0.75..1.35).contains(&ratio),
            "sloped band {b}: traced {:.3} Eyring {:.3}",
            a_sloped.rt60[b],
            a_sloped.eyring[b]
        );
    }
    let c_flat = a_flat.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
    let c_sloped = a_sloped.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
    let expected_z = sloped.room.ceiling_height_at(c_sloped.point.x, c_sloped.point.y);
    assert!((c_sloped.point.z - expected_z).abs() < 1e-6, "z={} vs {expected_z}", c_sloped.point.z);
    assert!(
        c_sloped.delay_ms < c_flat.delay_ms,
        "sloped {:.2} ms vs flat {:.2} ms",
        c_sloped.delay_ms,
        c_flat.delay_ms
    );

    let mut gable = flat.clone();
    gable.room = RoomDims::gable(4.5, 6.0, 0.9, 3.5, RidgeAxis::FrontToBack);
    gable.clamp_into_room();
    let a_gable = run(&gable);
    for b in 0..NB {
        let ratio = a_gable.rt60[b] / a_gable.eyring[b];
        assert!(
            (0.7..1.4).contains(&ratio),
            "gable band {b}: traced {:.3} Eyring {:.3}",
            a_gable.rt60[b],
            a_gable.eyring[b]
        );
    }
    let xs: Vec<f64> = (0..18).map(|i| (i as f64 + 0.5) * gable.room.width / 18.0).collect();
    let ys: Vec<f64> = (0..12).map(|j| (j as f64 + 0.5) * gable.room.length / 12.0).collect();
    let (v, _) = clarity_map(&gable, &xs, &ys, &AtomicBool::new(false)).unwrap();
    assert!(v[0].is_nan());
    assert!(v[9].is_finite());
}

#[test]
fn l_shape_u_shape_and_double_gable_ray_tracing_occlusion_and_diffraction() {
    use crate::room::{CutoutCorner, Footprint, SlopeWall};

    let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::BackRight,
        cut_width: 2.2,
        cut_length: 2.8,
    });
    let mut lay = Layout::preset(l_room, LayoutPreset::Stereo);
    lay.rt60_s = Liveliness::Furnished.rt60_s();
    let a_l = run(&lay);
    for b in 0..NB {
        let ratio = a_l.rt60[b] / a_l.eyring[b];
        assert!(
            (0.65..1.45).contains(&ratio),
            "L-shape band {b}: traced {:.3} Eyring {:.3}",
            a_l.rt60[b],
            a_l.eyring[b]
        );
    }
    let xs: Vec<f64> = (0..10).map(|i| (i as f64 + 0.5) * l_room.width / 10.0).collect();
    let ys: Vec<f64> = (0..12).map(|j| (j as f64 + 0.5) * l_room.length / 12.0).collect();
    let (cv, _) = clarity_map(&lay, &xs, &ys, &AtomicBool::new(false)).unwrap();
    assert!(cv[11 * 10 + 9].is_nan(), "L cutout cell must be NaN");
    assert!(cv[3 * 10 + 2].is_finite(), "L interior cell must be finite");

    let mut around = lay.clone();
    around.seat = Point3::new(2.2, 5.5, 1.1);
    around.speakers[0].pos = Point3::new(4.6, 2.8, 1.0);
    around.speakers[1].pos = Point3::new(1.2, 1.2, 1.0);
    let a_around = run(&around);
    assert!(
        a_around.speakers[0].shadow_db[B2K] > 6.0,
        "around-corner speaker should have Maekawa diffraction loss, got {:.2} dB",
        a_around.speakers[0].shadow_db[B2K]
    );
    assert!(
        a_around.speakers[1].shadow_db[B2K] < 0.1,
        "line-of-sight speaker should have ~0 shadow loss, got {:.2} dB",
        a_around.speakers[1].shadow_db[B2K]
    );

    let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
        side: SlopeWall::Back,
        notch_width: 2.0,
        notch_depth: 2.0,
        notch_offset: 0.0,
    });
    let mut u_lay = Layout::preset(u_room, LayoutPreset::Stereo);
    u_lay.rt60_s = Liveliness::Furnished.rt60_s();
    let a_u = run(&u_lay);
    assert!(a_u.rt60.iter().all(|v| v.is_finite() && *v > 0.1));
    let uxs: Vec<f64> = (0..12).map(|i| (i as f64 + 0.5) * u_room.width / 12.0).collect();
    let uys: Vec<f64> = (0..10).map(|j| (j as f64 + 0.5) * u_room.length / 10.0).collect();
    let (ucv, _) = clarity_map(&u_lay, &uxs, &uys, &AtomicBool::new(false)).unwrap();
    assert!(ucv[9 * 12 + 6].is_nan(), "U notch cell must be NaN");
    assert!(ucv[9 * 12 + 2].is_finite(), "U wing cell must be finite");

    let attic = RoomDims::double_gable(5.0, 6.0, 1.2, 3.0, 1.3);
    let mut a_lay = Layout::preset(attic, LayoutPreset::Stereo);
    a_lay.rt60_s = Liveliness::Furnished.rt60_s();
    a_lay.clamp_into_room();
    let res_a = run(&a_lay);
    for b in 0..NB {
        let ratio = res_a.rt60[b] / res_a.eyring[b];
        assert!(
            (0.70..1.40).contains(&ratio),
            "DoubleGable band {b}: traced {:.3} Eyring {:.3}",
            res_a.rt60[b],
            res_a.eyring[b]
        );
    }
    let c_refl = res_a.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
    let hz = attic.ceiling_height_at(c_refl.point.x, c_refl.point.y);
    assert!((c_refl.point.z - hz).abs() < 1e-6, "attic ceiling hit z={} vs {hz}", c_refl.point.z);
}

#[test]
fn u_shape_notch_detour_stays_inside_room_and_reports_wall_blocked() {
    use crate::room::{Footprint, SlopeWall};

    let u_room = RoomDims::new(3.8, 3.8, 2.5).with_footprint(Footprint::UShape {
        side: SlopeWall::Front,
        notch_width: 1.4,
        notch_depth: 1.4,
        notch_offset: 0.0,
    });
    let mut lay = Layout::preset(u_room, LayoutPreset::Stereo);
    lay.seat = Point3::new(0.45, 1.9, 1.1);
    lay.speakers[0].pos = Point3::new(3.2, 0.25, 1.0);
    lay.speakers[1].pos = Point3::new(3.2, 3.55, 1.0);

    let delta = wall_detour_m(u_room, p3(lay.speakers[0].pos), p3(lay.seat)).expect("wall blocked");
    assert!(delta > 0.25, "expected valid corner detour > 0.25 m, got {delta:.3} m");
    assert!(wall_detour_m(u_room, p3(lay.speakers[1].pos), p3(lay.seat)).is_none());

    let a = run(&lay);
    assert!(a.speakers[0].wall_blocked);
    assert!(!a.speakers[1].wall_blocked);
    assert!(a.speakers[0].shadow_db[B4K] > 15.0, "got {:.1} dB", a.speakers[0].shadow_db[B4K]);
    assert!(a.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("wall blocks")));
}

#[test]
fn continuous_furnishings_smooth_maekawa_rug_overlap_and_clarity_barron_lee() {
    for l in Liveliness::ALL {
        let got = furnishings_per_m3_for_rt60(l.rt60_s());
        let want = furnishings_per_m3(l);
        for b in 0..NB {
            assert!((got[b] - want[b]).abs() < 1e-12);
        }
    }
    let mid_f = furnishings_per_m3_for_rt60(0.55);
    assert!(
        mid_f[3] > furnishings_per_m3(Liveliness::Bare)[3] && mid_f[3] < furnishings_per_m3(Liveliness::Furnished)[3]
    );

    assert!(barrier_loss_db(1e-4, 125.0) < 0.5, "grazing loss too high: {}", barrier_loss_db(1e-4, 125.0));

    let mut lay = stereo(Liveliness::Bare);
    lay.objects.push(RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.5, 2.0));
    lay.objects.push(RoomObject { h: 0.85, ..RoomObject::sized(ObjectKind::Sofa, 1.2, 2.5, 2.0, 0.9) });
    let scene = Scene::new(&lay);
    let (parts, surface) = scene.absorption();
    let rug_a = parts.iter().find(|(n, _)| n == RUG.name).unwrap().1[3];
    assert!((rug_a / RUG.alpha[3] - 3.2).abs() < 1e-6, "exposed rug area = {}", rug_a / RUG.alpha[3]);
    let expected_surf = lay.room.surface() - 1.8 + (1.8 + 2.0 * 0.85 * (2.0 + 0.9));
    assert!((surface - expected_surf).abs() < 1e-6, "surface {surface} vs {expected_surf}");

    let mut big = Layout::preset(RoomDims::new(8.0, 10.0, 4.0), LayoutPreset::Stereo);
    big.rt60_s = Liveliness::Treated.rt60_s();
    let traced = mid(&run(&big).c50);
    let (_, map_seat) = clarity_map(&big, &[4.0], &[6.2], &AtomicBool::new(false)).unwrap();
    assert!((map_seat - traced).abs() < 2.5, "large treated room: map {map_seat:.2} dB vs rays {traced:.2} dB");

    let tall = Layout::preset(RoomDims::new(10.0, 12.0, 14.0), LayoutPreset::Stereo);
    let at = run(&tall);
    assert!((at.volume_m3 - tall.room.volume()).abs() < 1e-6, "tall room clamped: {}", at.volume_m3);

    let mut shad = stereo(Liveliness::Bare);
    let sp = shad.speakers[0].pos;
    let seat = shad.seat;
    let mx = 0.5 * (sp.x + seat.x);
    let my = 0.5 * (sp.y + seat.y);
    shad.objects.push(RoomObject { h: 2.2, ..RoomObject::sized(ObjectKind::Cabinet, mx - 0.35, my - 0.15, 0.7, 0.3) });
    let a_shad = run(&shad);
    for tip in &a_shad.tips {
        assert!(!tip.text.contains(" -") || !tip.text.contains("dB below"), "sign flip in tip: {}", tip.text);
    }
}

#[test]
fn rays_in_a_room_with_a_bay_always_meet_a_surface() {
    use crate::room::{Bay, RidgeAxis, SlopeWall};
    // A gable ridge over the middle of a back bay's opening: the bay's flat ceiling is lower than
    // the main room's over the opening, and the face between them stops rays heading in high up.
    let room = RoomDims::gable(4.5, 6.6, 2.4, 3.6, RidgeAxis::FrontToBack).with_bay(Some(Bay::new(SlopeWall::Back)));
    let (_, h) = room.bay_header().expect("a face above the opening");
    let l = Layout::preset(room, LayoutPreset::Stereo);
    let scene = Scene::new(&l);
    let o = [2.25, 5.8, 3.4];
    assert!(o[2] > h && o[2] < room.ceiling_height_at(o[0], o[1]));
    let n = 2000;
    let mut header_hits = 0;
    for k in 0..n {
        // Directions spread evenly over the sphere.
        let z = 1.0 - 2.0 * (k as f64 + 0.5) / n as f64;
        let a = k as f64 * PI * (3.0 - 5f64.sqrt());
        let s = (1.0 - z * z).sqrt();
        let d = [s * a.cos(), s * a.sin(), z];
        let (t, nrm, mat) = scene.hit(o, d);
        assert!(t.is_finite() && t < 10.0, "ray {d:?} escaped");
        let p = [o[0] + t * d[0], o[1] + t * d[1], o[2] + t * d[2]];
        let q = room.bay_outline().unwrap();
        let over_opening = p[0] > q[0][0] && p[0] < q[3][0] && p[2] > h + 1e-6;
        if nrm == [0.0, -1.0, 0.0] && (p[1] - 6.0).abs() < 1e-6 && over_opening {
            assert_eq!(mat.name, CEILING.name);
            header_hits += 1;
        }
    }
    assert!(header_hits > 0);
    let a = run(&l);
    assert!(a.rt60.iter().all(|t| t.is_finite() && *t > 0.0));
}

/// A room 4.5 x 6.6 x 2.5 m with `bay` and the stereo preset's speakers and seat.
fn bay_layout(bay: crate::room::Bay) -> Layout {
    let room = RoomDims::new(4.5, 6.6, 2.5).with_bay(Some(bay));
    Layout::preset(room, LayoutPreset::Stereo)
}

#[test]
fn bay_glass_and_drapes_count_in_eyring_absorption_and_clarity() {
    use crate::planner::{Drapes, WindowSpec};
    use crate::room::{Bay, SlopeWall};
    let bay = Bay { opening: 3.5, front: 2.5, depth: 1.0, ..Bay::new(SlopeWall::Back) };
    let bare = bay_layout(bay);
    let glass = WindowSpec { drapes: Drapes::Heavy, drapes_closed: true, ..bay.glass };
    let draped = bay_layout(Bay { glass, ..bay });
    let (s_bare, s_draped) = (Scene::new(&bare), Scene::new(&draped));
    // Glass 2.2 m tall (floor to 0.3 m under the flat 2.5 m ceiling) on panes 2.5 m and twice
    // hypot(0.5, 1.0) m long.
    let expected = 2.2 * (2.5 + 2.0 * 0.5f64.hypot(1.0));
    let (parts, surface) = s_bare.absorption();
    let mat = crate::openings::window_material(&bay.glass);
    let (_, a) = parts.iter().find(|(n, _)| n == "Bay window").expect("a bay glass entry");
    assert!((a[0] / mat.alpha[0] - expected).abs() < 1e-9, "{}", a[0] / mat.alpha[0]);
    // The glass takes the place of wall, so the total surface stays the same.
    let (parts_d, surface_d) = s_draped.absorption();
    assert!((surface - surface_d).abs() < 1e-9);
    assert!(parts_d.iter().any(|(n, _)| n == "Bay window, heavy drapes closed"));
    let walls = |p: &[(String, Bands)]| p.iter().find(|(n, _)| n == WALLS.name).unwrap().1[0] / WALLS.alpha[0];
    assert!((walls(&parts) + expected - bare.room.wall_area_total()).abs() < 1e-9);
    // Closing heavy drapes shortens the decay at 1 kHz and changes the clarity map.
    let (e_bare, e_draped) = (s_bare.eyring()[3], s_draped.eyring()[3]);
    assert!(e_draped < e_bare - 0.05, "Eyring {e_bare:.3} s bare, {e_draped:.3} s draped");
    let (xs, ys) = ([2.25], [3.0]);
    let (c_bare, _) = clarity_map(&bare, &xs, &ys, &AtomicBool::new(false)).unwrap();
    let (c_draped, _) = clarity_map(&draped, &xs, &ys, &AtomicBool::new(false)).unwrap();
    assert!(c_draped[0] > c_bare[0] + 0.1, "C50 {:.2} dB bare, {:.2} dB draped", c_bare[0], c_draped[0]);
}

#[test]
fn a_panel_on_a_bay_pane_covers_its_glass_in_eyring_and_the_rays() {
    use crate::room::{Bay, SlopeWall};
    // A box bay: its front pane is at y = 6.6, where a back-wall panel with no wall line sits.
    let bay = Bay { opening: 2.4, front: 2.4, ..Bay::new(SlopeWall::Back) };
    let plain = bay_layout(bay);
    let mut paneled = plain.clone();
    paneled.panels.push(Panel { wall: Wall::Back, at: 2.25, width: 2.0, coord: None });
    let (s0, s1) = (Scene::new(&plain), Scene::new(&paneled));
    let glass = crate::openings::window_material(&bay.glass);
    let area = |s: &Scene, name: &str, mat: &Material| {
        s.absorption().0.iter().find(|(n, _)| n == name).map_or(0.0, |(_, a)| a[0] / mat.alpha[0])
    };
    // The panel, 2.0 m wide and 1.2 m tall, takes the place of that much glass, not wall.
    let covered = 2.0 * (PANEL_Z_M.1 - PANEL_Z_M.0);
    assert!((area(&s1, PANELS.name, &PANELS) - covered).abs() < 1e-9);
    assert!((area(&s0, "Bay window", glass) - area(&s1, "Bay window", glass) - covered).abs() < 1e-9);
    assert!((area(&s0, WALLS.name, &WALLS) - area(&s1, WALLS.name, &WALLS)).abs() < 1e-9);
    // The rays meet the panel where it hangs and the glass above it.
    let (_, _, mat) = s1.hit([2.25, 5.0, 1.0], [0.0, 1.0, 0.0]);
    assert_eq!(mat.name, PANELS.name);
    let (_, _, mat) = s1.hit([2.25, 5.0, 2.0], [0.0, 1.0, 0.0]);
    assert_eq!(mat.name, glass.name);
    let (_, _, mat) = s0.hit([2.25, 5.0, 1.0], [0.0, 1.0, 0.0]);
    assert_eq!(mat.name, glass.name);
}

#[test]
fn reflections_off_a_bay_are_labelled_as_the_bay() {
    use crate::room::{Bay, SlopeWall};
    let mut l = bay_layout(Bay::new(SlopeWall::Back));
    l.seat = Point3::new(0.8, 5.5, 1.1);
    let a = run(&l);
    let panes: Vec<_> = l.room.wall_segments().into_iter().filter(|s| s.bay).collect();
    let mut on_bay = 0;
    for r in a.speakers.iter().flat_map(|s| &s.reflections) {
        let p = r.point;
        let on_pane = panes.iter().any(|s| s.signed_dist(p.x, p.y).abs() < 1e-6 && s.covers(p.x, p.y, 1e-6));
        if r.surface == Surface::Bay {
            assert!(on_pane, "{p:?}");
            assert_eq!(describe_surface(&l, r), "bay window");
            on_bay += 1;
        } else if let Surface::Wall(w) = r.surface {
            assert!(!on_pane, "{w:?} at {p:?}");
        }
    }
    assert!(on_bay > 0);
}

/// Rooms whose 4.5 x 6 m main room has a ceiling sloping from 2.4 to 3.6 m up towards a wall
/// next to a bay's wall, for a bay on each wall: the ceiling rises along the opening, so there is
/// a face above it. Each comes with its scene (without furniture or panels).
fn bays_under_a_slope_along_the_opening() -> Vec<(RoomDims, Scene)> {
    use crate::room::{bay_xy, Bay, SlopeWall};
    let mut out = Vec::new();
    for wall in SlopeWall::ALL {
        let sides = match wall {
            SlopeWall::Front | SlopeWall::Back => [SlopeWall::Left, SlopeWall::Right],
            SlopeWall::Left | SlopeWall::Right => [SlopeWall::Front, SlopeWall::Back],
        };
        for high in sides {
            let bay = Bay { offset: 0.4, ..Bay::new(wall) };
            let [dw, dl] = bay_xy(wall, 0.0, bay.depth);
            let main = RoomDims::slanted(4.5, 6.0, 2.4, 3.6, high);
            let room = RoomDims { width: 4.5 + dw, length: 6.0 + dl, bay: Some(bay), ..main };
            let mut l = Layout::preset(room, LayoutPreset::Stereo);
            l.objects.clear();
            l.panels.clear();
            out.push((room, Scene::new(&l)));
        }
    }
    out
}

#[test]
fn rays_at_the_wall_beside_a_bay_and_the_face_above_it_are_not_lost() {
    use crate::room::bay_xy;
    for (room, scene) in bays_under_a_slope_along_the_opening() {
        let wall = room.bay.unwrap().wall;
        let (header, h) = room.bay_header().expect("a face above the opening");
        let [mx0, my0, mx1, my1] = room.main_box();
        // The main room as a room of its own gives the heights to aim at.
        let main = RoomDims { width: mx1 - mx0, length: my1 - my0, bay: None, ..room };
        let main_h = |x: f64, y: f64| main.ceiling_height_at(x - mx0, y - my0);
        let q = room.bay_outline().unwrap();
        let [a0, m] = bay_xy(wall, q[0][0], q[0][1]);
        let [a1, _] = bay_xy(wall, q[3][0], q[3][1]);
        let [lo, _] = bay_xy(wall, mx0, my0);
        let [hi, _] = bay_xy(wall, mx1, my1);
        let origins = [[0.3, 0.4, 1.2], [0.5, 0.5, 2.2], [0.7, 0.3, 0.6]]
            .map(|[u, v, z]| [mx0 + u * (mx1 - mx0), my0 + v * (my1 - my0), z]);
        let mut aimed = [0, 0];
        for o in origins {
            for i in 0..=60 {
                let a = lo + (hi - lo) * (0.005 + 0.99 * i as f64 / 60.0);
                let on_opening = a > a0 + 1e-6 && a < a1 - 1e-6;
                if !on_opening && a > a0 - 1e-6 && a < a1 + 1e-6 {
                    continue;
                }
                let [x, y] = bay_xy(wall, a, m);
                let top = main_h(x, y);
                // Beside the opening, up the whole wall; on the opening, up the face above it.
                let bottom = if on_opening { h } else { 0.0 };
                for j in 1..30 {
                    let z = bottom + (top - bottom) * j as f64 / 30.0;
                    let d = sub([x, y, z], o);
                    let dist = dot(d, d).sqrt();
                    let d = [d[0] / dist, d[1] / dist, d[2] / dist];
                    let (t, nrm, mat) = scene.hit(o, d);
                    assert!((t - dist).abs() < 1e-6, "{wall:?} ray from {o:?} to ({x}, {y}, {z}) met {t} (not {dist})");
                    if on_opening {
                        assert_eq!(nrm, [header.normal[0], header.normal[1], 0.0]);
                        assert_eq!(mat.name, CEILING.name);
                    }
                    aimed[on_opening as usize] += 1;
                }
            }
        }
        assert!(aimed[0] > 500 && aimed[1] > 500, "{aimed:?}");
    }
}

#[test]
fn trace_meets_a_surface_at_every_step_in_rooms_with_a_bay() {
    for (room, scene) in bays_under_a_slope_along_the_opening() {
        let [mx0, my0, mx1, my1] = room.main_box();
        let src = [0.5 * (mx0 + mx1), 0.5 * (my0 + my1), 1.2];
        let rcv = [mx0 + 0.3 * (mx1 - mx0), my0 + 0.6 * (my1 - my0), 1.1];
        RAYS_LOST.with(|n| n.set(0));
        let hist = trace(&scene, src, [0.0, 1.0, 0.0], rcv, 3000, 0.5, 7, &dir_mean(), &AtomicBool::new(false));
        assert!(hist.is_some());
        assert_eq!(RAYS_LOST.with(|n| n.get()), 0, "{:?}", room.bay);
    }
}

#[test]
fn speaker_toe_changes_3d_sidewall_reflection_and_clarity_map() {
    let mut lay_in = stereo(Liveliness::Furnished);
    lay_in.speakers[0].pos = Point3::new(0.75, 0.9, 1.0);
    lay_in.speakers[1].pos = Point3::new(3.75, 0.9, 1.0);
    lay_in.seat = Point3::new(2.25, 3.6, 1.0);
    lay_in.speakers[0].toe_deg = Some(30.0);
    lay_in.speakers[1].toe_deg = Some(30.0);

    let mut lay_out = lay_in.clone();
    lay_out.speakers[0].toe_deg = Some(-15.0);
    lay_out.speakers[1].toe_deg = Some(-15.0);

    let a_in = run(&lay_in);
    let a_out = run(&lay_out);
    let lw_in =
        a_in.speakers[0].reflections.iter().find(|r| matches!(r.surface, Surface::Wall(Wall::Left))).unwrap().level_db
            [B4K];
    let lw_out =
        a_out.speakers[0].reflections.iter().find(|r| matches!(r.surface, Surface::Wall(Wall::Left))).unwrap().level_db
            [B4K];
    assert!(
        lw_out > lw_in + 1.0,
        "toe-out should raise 4 kHz left-wall reflection vs direct sound: out={lw_out:.2}, in={lw_in:.2}"
    );

    let xs = vec![2.25];
    let ys = vec![3.6];
    let (_, c50_in) = clarity_map(&lay_in, &xs, &ys, &AtomicBool::new(false)).unwrap();
    let (_, c50_out) = clarity_map(&lay_out, &xs, &ys, &AtomicBool::new(false)).unwrap();
    assert!(
        c50_in > c50_out,
        "aiming speakers toward seat should give higher C50 at seat than toeing out: in={c50_in:.2}, out={c50_out:.2}"
    );
}

#[test]
fn a_rug_changes_only_the_rays_it_scatters() {
    // The same room twice; in the second a rug covers the floor. At 125 Hz it absorbs what the
    // floor absorbs and scatters twice as much.
    assert_eq!(RUG.alpha[0], FLOOR.alpha[0]);
    assert_eq!(RUG.scattering, FLOOR.scattering.map(|s| 2.0 * s));
    let bare = stereo(Liveliness::Bare);
    let mut rug = bare.clone();
    rug.objects.push(RoomObject::sized(ObjectKind::Rug, 0.0, 0.0, 4.5, 6.0));
    let ends = |lay: &Layout| {
        RAY_ENDS.with(|e| e.borrow_mut().clear());
        let hist = trace(
            &Scene::new(lay),
            [1.2, 0.9, 1.0],
            [0.0, 1.0, 0.0],
            [2.3, 3.7, 1.1],
            2000,
            0.2,
            7,
            &dir_mean(),
            &AtomicBool::new(false),
        );
        assert!(hist.is_some());
        RAY_ENDS.with(|e| e.take())
    };
    let (a, b) = (ends(&bare), ends(&rug));
    assert_eq!((a.len(), b.len()), (2000, 2000));
    // A ray the floor scatters in neither room, or in both, follows the same path in both. With
    // one random stream for all rays, every ray after the first changed one would differ.
    let same = a.iter().zip(&b).filter(|(x, y)| x == y).count();
    assert!(same > 1000, "{same} of 2000 rays unchanged");
    assert!(same < 2000, "the rug scatters some rays the floor reflected");
    // The same room and seed give the same rays again.
    assert_eq!(ends(&bare), a);
}

#[test]
fn the_scatter_draw_keeps_the_energy_of_every_band() {
    // The same value in every band: that is the chance, and the energy is left exactly as it is.
    let uneven = [0.0, 0.15, 0.3, 0.6, 0.9, 1.0];
    let mut later = PathWeights::new();
    later.step(&uneven, later.chance(&uneven), true);
    for w in [PathWeights::new(), later] {
        for s in [0.0, 0.05, 0.55, 1.0] {
            let p = w.chance(&flat(s));
            assert_eq!(p, s);
            assert!(p == 0.0 || { w }.step(&flat(s), p, true) == flat(1.0));
            assert!(p == 1.0 || { w }.step(&flat(s), p, false) == flat(1.0));
        }
    }
    // A value per band: over every way a path can go, each band keeps its energy on average, and
    // never counts more than NB times.
    fn walk(w: PathWeights, chance: f64, left: u32, surfaces: &[Bands], mean: &mut Bands) {
        assert!(w.0.iter().all(|&v| v <= NB as f64 + 1e-9), "{w:?}");
        let Some(next) = left.checked_sub(1) else {
            (0..NB).for_each(|b| mean[b] += chance * w.0[b]);
            return;
        };
        let s = &surfaces[left as usize % surfaces.len()];
        let p = w.chance(s);
        for (scattered, q) in [(true, p), (false, 1.0 - p)] {
            if q > 0.0 {
                let mut w = w;
                w.step(s, p, scattered);
                walk(w, chance * q, next, surfaces, mean);
            }
        }
    }
    let mut mean = flat(0.0);
    walk(PathWeights::new(), 1.0, 12, &[uneven, flat(0.05), [0.8, 0.8, 0.5, 0.2, 0.2, 0.1]], &mut mean);
    assert!(mean.iter().all(|m| (m - 1.0).abs() < 1e-9), "{mean:?}");
}

#[test]
fn each_band_scatters_by_its_own_value() {
    // Hard shelves facing each other under a soft ceiling and over a carpet: sound mirrored
    // between them lives on, sound they scatter soon meets something soft.
    let mut lay = stereo(Liveliness::Bare);
    lay.floor_covering = FloorCovering::CarpetOnUnderlay;
    let mut ceiling = RoomObject::sized(ObjectKind::Panel15, 0.0, 0.0, 4.5, 6.0);
    ceiling.mount = Mount::Ceiling;
    let shelf = |x: f64| RoomObject { h: 2.3, ..RoomObject::sized(ObjectKind::Bookshelf, x, 0.0, 0.3, 6.0) };
    lay.objects = vec![shelf(0.0), shelf(4.2), ceiling];
    // Reflected energy per band after the first 60 ms.
    let late = |scattering: Bands| -> Bands {
        let mut scene = Scene::new(&lay);
        for ob in scene.obstacles.iter_mut().filter(|ob| ob.mat.name == BOOKSHELF.name) {
            ob.mat = Material { alpha: flat(0.02), scattering, ..ob.mat };
        }
        let hist = trace(
            &scene,
            [1.2, 0.9, 1.0],
            [0.0, 1.0, 0.0],
            [2.3, 3.7, 1.1],
            20_000,
            0.4,
            7,
            &dir_mean(),
            &AtomicBool::new(false),
        )
        .unwrap();
        std::array::from_fn(|b| hist[60..].iter().map(|e| e[b]).sum())
    };
    // With a value per band, a band gets what it gets when every band has that band's value.
    let mixed = late([0.05, 0.05, 0.40, 0.90, 0.90, 0.90]);
    let (low, high) = (late(flat(0.05)), late(flat(0.90)));
    for (b, same, other) in [(0, &low, &high), (1, &low, &high), (3, &high, &low), (4, &high, &low), (5, &high, &low)] {
        let (same, other) = (mixed[b] / same[b], mixed[b] / other[b]);
        assert!((same - 1.0).abs() < 0.25, "band {b}: {same}");
        assert!(!(0.5..=2.0).contains(&other), "band {b}: {other}");
    }
}

#[test]
fn speaker_tilt_changes_3d_floor_ceiling_reflections_and_vertical_clarity() {
    let mut base = stereo(Liveliness::Furnished);
    base.speakers[0].pos = Point3::new(1.2, 0.9, 1.0);
    base.speakers[1].pos = Point3::new(3.3, 0.9, 1.0);
    base.seat = Point3::new(2.25, 3.4, 1.0);
    base.speakers[0].toe_deg = Some(0.0);
    base.speakers[1].toe_deg = Some(0.0);

    let mut lay_up = base.clone();
    lay_up.speakers[0].tilt_deg = Some(20.0);
    lay_up.speakers[1].tilt_deg = Some(20.0);

    let mut lay_down = base.clone();
    lay_down.speakers[0].tilt_deg = Some(-20.0);
    lay_down.speakers[1].tilt_deg = Some(-20.0);

    let a_up = run(&lay_up);
    let a_down = run(&lay_down);
    let refl_4k = |a: &Acoustics, surf: Surface| {
        a.speakers[0].reflections.iter().find(|r| r.surface == surf).unwrap().level_db[B4K]
    };
    let floor_up = refl_4k(&a_up, Surface::Floor);
    let floor_down = refl_4k(&a_down, Surface::Floor);
    let ceil_up = refl_4k(&a_up, Surface::Ceiling);
    let ceil_down = refl_4k(&a_down, Surface::Ceiling);
    assert!(
        floor_down > floor_up + 1.5,
        "tilting down should raise 4 kHz floor bounce vs tilting up: down={floor_down:.2}, up={floor_up:.2}"
    );
    assert!(
        ceil_up > ceil_down + 1.5,
        "tilting up should raise 4 kHz ceiling bounce vs tilting down: up={ceil_up:.2}, down={ceil_down:.2}"
    );

    // Vertical clarity slice: tilting up boosts C50 above horizontal vs below; tilting down reverses it.
    let ys = vec![3.4];
    let zs = vec![0.4, 1.8];
    let (up_vals, _) = clarity_side_map(&lay_up, 2.25, &ys, &zs, &AtomicBool::new(false)).unwrap();
    let (down_vals, _) = clarity_side_map(&lay_down, 2.25, &ys, &zs, &AtomicBool::new(false)).unwrap();
    assert!(
        up_vals[1] > down_vals[1] && down_vals[0] > up_vals[0],
        "vertical clarity should follow tilt beam: up={up_vals:?}, down={down_vals:?}"
    );

    // Bookshelf vs Tower with same requested +20° tilt: tower clamps to +10°, yielding less ceiling boost.
    let mut lay_tower = lay_up.clone();
    lay_tower.speakers[0].kind = crate::planner::SpeakerKind::Tower;
    lay_tower.speakers[1].kind = crate::planner::SpeakerKind::Tower;
    let a_tower = run(&lay_tower);
    let ceil_tower = refl_4k(&a_tower, Surface::Ceiling);
    assert!(
        ceil_up > ceil_tower + 0.3 && ceil_tower > ceil_down + 0.5,
        "tower (+10° clamp) should sit between bookshelf (+20°) and down (-20°): book={ceil_up:.2}, tower={ceil_tower:.2}, down={ceil_down:.2}"
    );
}

#[test]
fn desktop_speaker_and_desktop_stand_acoustics_reflections_and_zero_lost_rays() {
    use crate::planner::SeatStyle;

    let mut l = stereo(Liveliness::Furnished);
    l.seat_style = SeatStyle::Head;
    // Wide 1.6 m × 0.8 m desk (h = 0.75 m) against the front area; listener sitting at desk.
    let desk = RoomObject::sized(ObjectKind::Desk, 1.45, 0.40, 1.60, 0.80);
    l.objects.push(desk);
    l.seat = Point3::new(2.25, 1.35, 1.12);
    l.speakers[0].pos = Point3::new(1.75, 0.55, 1.0);
    l.speakers[1].pos = Point3::new(2.75, 0.55, 1.0);
    // Sit both bookshelves directly on the 75 cm desk (no stand).
    for sp in &mut l.speakers {
        sp.lift_to(0.75, l.room.height);
    }
    assert!(l.speakers[0].stand_disabled);
    assert!((l.speakers[0].pos.z - 1.01).abs() < 1e-9);

    RAYS_LOST.with(|n| n.set(0));
    let a_desk = run(&l);
    assert_eq!(RAYS_LOST.with(|n| n.get()), 0, "no lost rays in desktop setup");
    let sp0 = &a_desk.speakers[0];
    assert!(sp0.blocked_by.is_empty(), "speaker on desk must have clear direct path");

    // Exact image-source desk-top first reflection at z = 0.75 m.
    let top_desk = sp0
        .reflections
        .iter()
        .find(|r| r.surface == Surface::Object { index: 0, top: true })
        .expect("desk-top first reflection");
    let s0 = l.speakers[0].pos;
    let img0 = Point3::new(s0.x, s0.y, 2.0 * 0.75 - s0.z);
    let expected_delay0 = (img0.dist(&l.seat) - s0.dist(&l.seat)) / C * 1000.0;
    assert!((top_desk.delay_ms - expected_delay0).abs() < 1e-5);
    assert!((top_desk.point.z - 0.75).abs() < 1e-9);
    // Floor bounce ray is shadowed by the solid desk top underneath the nearfield path.
    assert!(
        !sp0.reflections.iter().any(|r| r.surface == Surface::Floor),
        "desk top should shadow direct floor bounce for desktop speaker"
    );

    // Raise both speakers on a 15 cm desktop stand (base stays on desk at 0.75 m, tweeter at 1.16 m).
    let mut l_riser = l.clone();
    for sp in &mut l_riser.speakers {
        sp.set_stand_height(0.15, l_riser.room.height);
    }
    assert!((l_riser.speakers[0].support_z() - 0.75).abs() < 1e-9);
    assert!((l_riser.speakers[0].pos.z - 1.16).abs() < 1e-9);

    RAYS_LOST.with(|n| n.set(0));
    let a_riser = run(&l_riser);
    assert_eq!(RAYS_LOST.with(|n| n.get()), 0, "no lost rays with desktop stands");
    let top_riser = a_riser.speakers[0]
        .reflections
        .iter()
        .find(|r| r.surface == Surface::Object { index: 0, top: true })
        .expect("desk-top reflection with desktop stand");
    assert!(
        top_riser.delay_ms > top_desk.delay_ms + 0.15,
        "desktop stand should lengthen desk-bounce delay: {:.3} ms vs {:.3} ms",
        top_riser.delay_ms,
        top_desk.delay_ms
    );
    assert!(
        top_riser.level_db[B4K] < top_desk.level_db[B4K],
        "desktop stand should weaken 4 kHz desk-bounce level via path & vertical directivity: {:.2} vs {:.2}",
        top_riser.level_db[B4K],
        top_desk.level_db[B4K]
    );
}

#[test]
fn lifted_tower_on_table_acoustics_reflections_and_zero_lost_rays() {
    let mut base = stereo(Liveliness::Furnished);
    for sp in &mut base.speakers {
        sp.kind = crate::planner::SpeakerKind::Tower;
        sp.tilt_deg = Some(0.0);
    }
    let a_floor = run(&base);

    // Lift towers onto a 75 cm table/cabinet (tweeter 1.75 m, woofers 1.15 m).
    let mut lifted = base.clone();
    for sp in &mut lifted.speakers {
        sp.lift_to(0.75, lifted.room.height);
    }
    RAYS_LOST.with(|n| n.set(0));
    let a_lifted = run(&lifted);
    assert_eq!(RAYS_LOST.with(|n| n.get()), 0);

    let delay_of =
        |a: &Acoustics, surf: Surface| a.speakers[0].reflections.iter().find(|r| r.surface == surf).unwrap().delay_ms;
    assert!(
        delay_of(&a_lifted, Surface::Ceiling) < delay_of(&a_floor, Surface::Ceiling),
        "lifted tower is closer to ceiling -> shorter ceiling bounce delay"
    );
    assert!(
        delay_of(&a_lifted, Surface::Floor) > delay_of(&a_floor, Surface::Floor),
        "lifted tower is higher above floor -> longer floor bounce delay"
    );
    assert!(a_lifted.c50.iter().all(|v| v.is_finite()));
    assert!(a_lifted.rt60.iter().all(|v| v.is_finite() && *v > 0.05));
}

#[test]
fn nearfield_high_dr_shortens_edt_below_rt60() {
    let mut lay = stereo(Liveliness::Furnished);
    // Move seat very close to speakers (nearfield: ~0.45 m, high direct-to-reverberant ratio).
    lay.seat = Point3::new(2.25, 1.35, 1.0);
    lay.speakers[0].pos = Point3::new(1.95, 1.0, 1.0);
    lay.speakers[1].pos = Point3::new(2.55, 1.0, 1.0);
    let a = run(&lay);
    let sp = &a.speakers[0];
    // At 2 kHz in nearfield (DRR > +5 dB), ISO 3382-1 EDT must be much shorter than RT60
    // (never falling back to full RT60).
    assert!(sp.dr_db[B2K] > 4.0, "expected high DRR, got {:.1} dB", sp.dr_db[B2K]);
    assert!(
        sp.edt[B2K] < sp.rt60[B2K] * 0.5,
        "nearfield EDT ({:.3} s) should be much shorter than RT60 ({:.3} s)",
        sp.edt[B2K],
        sp.rt60[B2K]
    );
}

#[test]
fn open_single_door_leaf_reports_positive_clear_below_m() {
    use crate::planner::{ObjectKind, RoomObject};
    let mut lay = stereo(Liveliness::Furnished);
    // Left speaker near front-left, seat at center-back; place an open single door on the
    // left wall whose inward leaf sticks into the direct path at y = 2.0 m.
    lay.speakers[0].pos = Point3::new(0.6, 1.0, 1.0);
    lay.seat = Point3::new(1.2, 3.2, 1.0);
    let mut door = RoomObject::new(ObjectKind::Door, 0.0, 2.0);
    door.open = true;
    door.w = 0.9;
    door.d = 0.9;
    lay.objects.push(door);
    let a = run(&lay);
    let sp = &a.speakers[0];
    assert!(sp.blocked_by.contains(&0), "open door leaf should block direct path: blocked_by={:?}", sp.blocked_by);
    let pos = sp.blocked_by.iter().position(|&k| k == 0).unwrap();
    assert!(
        sp.clear_below_m[pos] > 0.5,
        "clear_below_m for open door leaf should be near ray height (~0.95 m), got {:.3} m",
        sp.clear_below_m[pos]
    );
}

#[test]
fn tv_reflects_sound_like_hard_surface_and_custom_door_height_applies() {
    use crate::planner::{ObjectKind, RoomObject};
    let mut lay = stereo(Liveliness::Furnished);
    lay.objects.clear();
    // Place a TV along the left wall between left speaker and seat so a crisp first reflection lands on the TV screen.
    let tv = RoomObject::sized(ObjectKind::Tv, 0.0, 1.4, 0.08, 1.45);
    lay.objects.push(tv);
    let a = run(&lay);
    let tv_refl = a
        .speakers
        .iter()
        .flat_map(|s| &s.reflections)
        .find(|r| matches!(r.surface, Surface::Object { index: 0, top: false }))
        .expect("TV screen should produce a specular early reflection");
    assert_eq!(describe_surface(&lay, tv_refl), "TV screen");
    assert_eq!(tv_refl.material, TV.name);

    // Custom door height flows into doorway_box and door_leaf_box.
    let room = lay.room;
    let mut door = RoomObject::sized(ObjectKind::Door, 0.0, 0.0, 0.9, 0.9);
    door.open = true;
    door.h = 2.35;
    let (_, hi_box) = crate::openings::doorway_box(room, &door).unwrap();
    let (_, hi_leaf) = crate::openings::door_leaf_box(room, &door).unwrap();
    assert!((hi_box[2] - 2.35).abs() < 1e-9);
    assert!((hi_leaf[2] - 2.35).abs() < 1e-9);
}

#[test]
fn overlapping_rugs_and_ceiling_panels_do_not_double_count_and_tv_clamps_mount_z() {
    use crate::planner::{ObjectKind, RoomObject};
    let mut lay = stereo(Liveliness::Bare);
    let r = RoomObject::sized(ObjectKind::Rug, 1.0, 2.0, 2.0, 2.0);
    let c = RoomObject::ceiling_panel(ObjectKind::Panel10, 2.0, 3.0, false);
    lay.objects = vec![r];
    let one_rug = Scene::new(&lay).absorption().0;
    lay.objects = vec![r, r];
    let two_rugs = Scene::new(&lay).absorption().0;
    let rug_a = |p: &[(String, Bands)]| p.iter().find(|(n, _)| n == "Rug").unwrap().1[0];
    assert!((rug_a(&one_rug) - rug_a(&two_rugs)).abs() < 1e-9, "overlapping identical rugs must union");

    lay.objects = vec![c];
    let one_ceil = Scene::new(&lay).absorption().0;
    lay.objects = vec![c, c];
    let two_ceil = Scene::new(&lay).absorption().0;
    let ceil_a = |p: &[(String, Bands)]| p.iter().find(|(n, _)| n == CEILING.name).unwrap().1[0];
    assert!((ceil_a(&one_ceil) - ceil_a(&two_ceil)).abs() < 1e-9, "overlapping identical ceiling panels must union");

    let mut tv_zero = RoomObject::sized(ObjectKind::Tv, 0.0, 1.5, 0.08, 1.45);
    tv_zero.mount_z = Some(0.0);
    let mut tv_neg = tv_zero;
    tv_neg.mount_z = Some(-5.0);
    assert_eq!(object_absorption(&tv_zero), object_absorption(&tv_neg));
}
