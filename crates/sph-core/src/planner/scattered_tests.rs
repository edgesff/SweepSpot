use super::super::early_score::ReflectionCache;
use super::super::panel_face_tests::{panel_at, stereo};
use super::super::reflections::direct_obstacles;
use super::super::*;
use super::*;
use crate::acoustics::{flat, Bands, WALLS};
use crate::panel_type::PanelType;

const AHEAD: (f64, f64, f64) = (0.0, 1.0, 0.0);

fn scattering_material(scattering: f64) -> Material {
    Material { name: "Test", alpha: flat(0.0), scattering: flat(scattering) }
}

fn only(d: Diffuser) -> Diffusers {
    Diffusers { pieces: vec![d], ..Default::default() }
}

/// The Early reflections part of the score of `lay`, 0 to 1.
fn quality(lay: &Layout) -> f64 {
    let obstacles = direct_obstacles(lay.room, &lay.objects);
    ReflectionCache::new(lay.room, lay).eval(lay, &obstacles, lay.seat, |i| lay.speakers[i].pos).unwrap()
}

/// The stereo room with a panel of the type `t` on every side-wall bounce.
fn with_panels(t: Option<&PanelType>) -> Layout {
    let bare = stereo();
    let mut lay = bare.clone();
    lay.panel_types = t.cloned().into_iter().collect();
    let id = t.map(|t| t.id);
    lay.objects = analyze(&bare).reflections.iter().map(|r| RoomObject { panel_type: id, ..panel_at(r) }).collect();
    lay
}

fn diffuser_type(alpha: Bands, scattering: f64) -> PanelType {
    PanelType { scattering: [Some(scattering); 6], ..PanelType::new(1, "Diffuser", alpha) }
}

#[test]
fn a_patch_sends_sound_to_the_seat_after_lamberts_law() {
    // One 20 cm square on the floor, 2 m from the speaker and the seat, both 45° off its normal.
    let patch = Patch { at: Point3::new(2.5, 2.5, 0.0), normal: [0.0, 0.0, 1.0], area: 0.04 };
    let d = Diffuser { object: 0, material: scattering_material(0.5), patches: vec![patch], patch_base: 0 };
    let h = 2.0_f64.sqrt();
    let (s, seat) = (Point3::new(2.5, 2.5 - h, h), Point3::new(2.5, 2.5 + h, h));
    // Aimed half-way down, so that the sound to the patch and to the seat leave at the same angle.
    let axis = ((0.0), (PI / 8.0).cos(), -(PI / 8.0).sin());
    let got = Scattered::to_seat(&only(d), &[], s, axis, seat).unwrap();
    let direct = 2.0 * h;
    let cosines = 0.5;
    let expected = 0.5 * cosines * 0.04 / (PI * 4.0 * 4.0) * direct * direct;
    // The air takes a little more from the longer path.
    assert!(got.energy() < expected && got.energy() > 0.99 * expected, "{} {expected}", got.energy());
    let step = step_of((4.0 - direct) / SPEED_OF_SOUND * 1000.0).unwrap();
    assert_eq!(got.steps.iter().position(|&e| e > 0.0), Some(step));
}

#[test]
fn the_size_of_the_patches_hardly_matters() {
    let (s, seat) = (Point3::new(1.0, 1.5, 1.0), Point3::new(2.0, 4.0, 1.2));
    let energy = |lo: [f64; 3], hi: [f64; 3]| {
        let d =
            Diffuser { object: 0, material: scattering_material(0.7), patches: patches(lo, hi, 0.0), patch_base: 0 };
        Scattered::to_seat(&only(d), &[], s, AHEAD, seat).unwrap().energy()
    };
    let whole = energy([0.0, 2.0, 0.5], [0.1, 3.2, 1.7]);
    // The same piece in sixteen parts has patches a quarter as large; its inner edges face
    // neither the speaker nor the seat, or are added here and left out below.
    let front = |n: usize| -> f64 {
        let size = 1.2 / n as f64;
        (0..n * n)
            .map(|i| {
                let (y, z) = (2.0 + (i % n) as f64 * size, 0.5 + (i / n) as f64 * size);
                energy([0.0999, y, z], [0.1, y + size, z + size])
            })
            .sum()
    };
    let fine = front(12);
    assert!((front(4) / fine - 1.0).abs() < 0.03, "{} {fine}", front(4));
    assert!(whole >= 0.97 * fine && whole < 1.2 * fine, "{whole} {fine}");
}

#[test]
fn the_faces_of_a_turned_piece_turn_with_it() {
    let (lo, hi) = ([1.0, 2.0, 0.5], [1.1, 2.6, 1.7]);
    let all = patches(lo, hi, 30.0_f64.to_radians());
    let area: f64 = all.iter().map(|p| p.area).sum();
    assert!((area - 2.0 * (0.1 * 0.6 + 0.1 * 1.2 + 0.6 * 1.2)).abs() < 1e-9, "{area}");
    for p in &all {
        let out = [p.at.x + 1e-4 * p.normal[0], p.at.y + 1e-4 * p.normal[1], p.at.z + 1e-4 * p.normal[2]];
        let inside = [p.at.x - 1e-4 * p.normal[0], p.at.y - 1e-4 * p.normal[1], p.at.z - 1e-4 * p.normal[2]];
        assert!(!crate::acoustics::obb_contains(out, lo, hi, 30.0_f64.to_radians()));
        assert!(crate::acoustics::obb_contains(inside, lo, hi, 30.0_f64.to_radians()));
    }
}

#[test]
fn only_types_with_scattering_values_change_the_score() {
    // Panels without a type, and with one that has no scattering values, scatter nothing here.
    let absorber = PanelType::new(1, "Absorber", crate::treatment::PANEL_10_MAT.alpha);
    for t in [None, Some(&absorber)] {
        assert!(Diffusers::new(stereo().room, &with_panels(t)).pieces.is_empty());
    }
    let lay = with_panels(Some(&diffuser_type(flat(0.1), 0.7)));
    assert_eq!(Diffusers::new(lay.room, &lay).pieces.len(), lay.objects.len());
    let mut off = lay.clone();
    off.objects[0].disabled = true;
    assert_eq!(Diffusers::new(off.room, &off).pieces.len(), lay.objects.len() - 1);
}

#[test]
fn a_diffuser_scores_between_a_wall_and_an_ideal_absorber() {
    let bare = quality(&stereo());
    let typed = |alpha: f64, scattering: f64| quality(&with_panels(Some(&diffuser_type(flat(alpha), scattering))));
    // One that only scatters is no longer as good as one that only absorbs.
    let (absorber, diffuser) = (typed(0.99, 0.0), typed(0.0, 0.99));
    assert!(absorber > diffuser + 0.004 && diffuser > bare + 0.01, "{absorber} {diffuser} {bare}");
    // No jump where the scattering starts.
    assert!((typed(0.2, 0.001) - typed(0.2, 0.0)).abs() < 1e-3);
    let plain = quality(&with_panels(Some(&PanelType::new(1, "Plaster", WALLS.alpha))));
    assert!((plain - bare).abs() < 0.05, "{plain} {bare}");
}

#[test]
fn a_diffuser_away_from_the_reflection_points_counts_unless_something_hides_it() {
    let bare = stereo();
    let mut lay = bare.clone();
    lay.panel_types = vec![diffuser_type(flat(0.1), 0.9)];
    // On the left wall, past the seat-side end of the reflection point.
    let bounce = analyze(&bare).reflections.iter().find(|r| r.wall == Wall::Left).unwrap().y;
    let panel = RoomObject::sized(ObjectKind::Panel10, 0.0, bounce + 0.5, 0.10, 0.60);
    lay.objects = vec![RoomObject { panel_type: Some(1), ..panel }];
    let energy = |lay: &Layout| {
        let found = Diffusers::new(lay.room, lay);
        let obstacles = direct_obstacles(lay.room, &lay.objects);
        let s = lay.speakers.iter().find(|s| s.role == crate::channels::Role::Left).unwrap().pos;
        Scattered::to_seat(&found, &obstacles, s, AHEAD, lay.seat).map_or(0.0, |s| s.energy())
    };
    let open = energy(&lay);
    assert!(open > 1e-4, "{open}");
    // A tall cabinet right in front of it, or standing over it.
    for (x, left) in [(0.11, 0.1), (0.0, 0.001)] {
        let mut hidden = lay.clone();
        let cabinet = RoomObject::sized(ObjectKind::Cabinet, x, bounce + 0.3, 0.4, 1.0);
        hidden.objects.push(RoomObject { h: 2.0, ..cabinet });
        assert!(energy(&hidden) < left * open, "{x}: {} {open}", energy(&hidden));
    }
}

#[test]
fn an_air_gap_adds_no_face() {
    let area = |gap: Option<f64>| {
        let mut lay = with_panels(Some(&diffuser_type(flat(0.1), 0.7)));
        lay.objects.truncate(1);
        lay.objects[0].air_gap = gap;
        Diffusers::new(lay.room, &lay).pieces[0].patches.iter().map(|p| p.area).sum::<f64>()
    };
    assert!((area(Some(0.10)) - area(None)).abs() < 1e-9);
}

#[test]
fn the_wall_above_a_low_bay_opening_stops_scattered_sound() {
    use crate::room::{Bay, RidgeAxis, SlopeWall};
    let room = RoomDims::gable(4.5, 6.6, 2.4, 3.6, RidgeAxis::FrontToBack).with_bay(Some(Bay::new(SlopeWall::Back)));
    let (segment, height) = room.bay_headers()[0];
    let mid = (0.5 * (segment.x0 + segment.x1), 0.5 * (segment.y0 + segment.y1));
    let d = Diffusers { walls: Some(room.floor_blockers()), headers: room.bay_headers(), ..Default::default() };
    let at = |along: f64, z: f64| Point3::new(mid.0 + along * segment.normal[0], mid.1 + along * segment.normal[1], z);
    assert!(d.walled_off(at(0.3, height + 0.2), at(-0.3, height + 0.1)));
    assert!(!d.walled_off(at(0.3, height - 0.2), at(-0.3, height - 0.1)));
}

#[test]
fn sound_within_a_millisecond_is_one_arrival_on_its_own_side_of_5_ms() {
    let at = |list: &[(f64, f64)]| {
        let mut steps = [0.0; STEPS];
        list.iter().for_each(|&(ms, e)| steps[step_of(ms).unwrap()] += e);
        steps
    };
    let scattered = Scattered { steps: at(&[(2.1, 0.1), (2.9, 0.1), (3.6, 0.1), (4.9, 0.05)]) };
    let mirrored = at(&[(2.6, 0.3), (5.1, 0.9)]);
    let [early, late] = scattered.arrivals(&mirrored);
    assert!((early.0 - 0.5).abs() < 1e-12 && (2.0..3.0).contains(&early.1), "{early:?}");
    // The mirrored sound at 5.1 ms has no scattered sound on its side, and is counted by itself.
    assert_eq!(late, (0.0, 0.0));
    assert_eq!((step_of(0.0), step_of(15.0), step_of(15.01)), (None, Some(STEPS - 1), None));
}

#[test]
fn a_diffuser_under_the_ceiling_counts_and_an_inner_wall_hides_one() {
    use crate::room::{CutoutCorner, Footprint};
    let energy = |lay: &Layout| {
        let obstacles = direct_obstacles(lay.room, &lay.objects);
        let s = lay.speakers.iter().find(|s| s.role == crate::channels::Role::Left).unwrap().pos;
        let found = Diffusers::new(lay.room, lay);
        Scattered::to_seat(&found, &obstacles, s, AHEAD, lay.seat).map_or(0.0, |s| s.energy())
    };
    let mut lay = stereo();
    lay.panel_types = vec![diffuser_type(flat(0.1), 0.7)];
    let typed = |o: RoomObject| RoomObject { panel_type: Some(1), ..o };
    let (left, seat) = (lay.speakers[0].pos, lay.seat);
    let (x, y) = (0.5 * (left.x + seat.x), 0.5 * (left.y + seat.y));
    lay.objects = vec![typed(RoomObject::ceiling_panel(ObjectKind::Panel10, x, y, true))];
    assert!(energy(&lay) > 1e-4);

    // On the wall beside the cutout of an L-shaped room, facing the back wing: the speaker and
    // the seat see it from the open side and not from across the cutout.
    let corner = CutoutCorner::BackRight;
    lay.room = lay.room.with_footprint(Footprint::LShape { corner, cut_width: 2.0, cut_length: 2.5 });
    let edge = (lay.room.width - 2.0, lay.room.length - 2.5);
    lay.objects = vec![typed(RoomObject::sized(ObjectKind::Panel10, edge.0 - 0.1, edge.1 + 0.3, 0.1, 0.6))];
    let found = Diffusers::new(lay.room, &lay);
    let at = found.pieces[0].patches[0].at;
    assert!(!found.walled_off(Point3::new(1.0, edge.1 - 0.5, 1.2), at));
    assert!(found.walled_off(Point3::new(edge.0 + 1.5, edge.1 - 0.2, 1.2), at));
}

#[test]
fn a_seat_right_at_a_diffuser_gets_a_finite_share() {
    // The limit for a patch right at the speaker or the seat: closer in, the share of the sound
    // does not grow without end.
    let share = |gap: f64| {
        let patch = Patch { at: Point3::new(2.0, 2.0, 1.0), normal: [0.0, -1.0, 0.0], area: 0.09 };
        let d = Diffuser { object: 0, material: scattering_material(0.5), patches: vec![patch], patch_base: 0 };
        let (s, seat) = (Point3::new(1.0, 0.0, 1.0), Point3::new(2.0, 2.0 - gap, 1.0));
        Scattered::to_seat(&only(d), &[], s, AHEAD, seat).unwrap().energy()
    };
    assert!(share(0.3) > 2.0 * share(0.6));
    assert!((share(0.01) / share(0.1) - 1.0).abs() < 0.3, "{} {}", share(0.01), share(0.1));
}

#[test]
fn non_score_scattering_alone_does_not_enable_scattered_scoring() {
    let bass_only =
        PanelType { scattering: [Some(0.0), None, None, None, None, None], ..PanelType::new(1, "Bass", flat(0.2)) };
    let lay = with_panels(Some(&bass_only));
    assert!(Diffusers::new(lay.room, &lay).pieces.is_empty());
    let mid_only = PanelType { scattering: [None, None, None, Some(0.0), None, None], ..bass_only };
    let lay = with_panels(Some(&mid_only));
    assert_eq!(Diffusers::new(lay.room, &lay).pieces.len(), lay.objects.len());
}

#[test]
fn legacy_panel_over_diffuser_does_not_double_count_and_speaker_cache_matches() {
    let diff = diffuser_type(flat(0.1), 0.9);
    let mut lay = with_panels(Some(&diff));
    let without_legacy = quality(&lay);
    let r = analyze(&stereo()).reflections[0];
    lay.panels.push(Panel { wall: r.wall, at: r.y, width: 1.2, coord: None });
    let with_legacy = quality(&lay);
    assert!((with_legacy - without_legacy).abs() < 1e-12, "{with_legacy} {without_legacy}");

    let obstacles = direct_obstacles(lay.room, &lay.objects);
    let uncached = ReflectionCache::new(lay.room, &lay);
    let cached = ReflectionCache::new(lay.room, &lay).with_speakers(&obstacles, &lay.speakers);
    for seat in [lay.seat, Point3::new(lay.seat.x + 0.3, lay.seat.y - 0.2, lay.seat.z)] {
        let a = uncached.eval(&lay, &obstacles, seat, |i| lay.speakers[i].pos);
        let b = cached.eval(&lay, &obstacles, seat, |i| lay.speakers[i].pos);
        assert_eq!(a, b);
    }
    // Moving a speaker bypasses the cache entry and still matches.
    let moved = |i: usize| {
        let p = lay.speakers[i].pos;
        if i == 0 {
            Point3::new(p.x + 0.1, p.y, p.z)
        } else {
            p
        }
    };
    assert_eq!(uncached.eval(&lay, &obstacles, lay.seat, moved), cached.eval(&lay, &obstacles, lay.seat, moved));
}

#[test]
fn tiny_scatter_does_not_shift_strongest_specular_delay() {
    let mut acc = super::super::early_score::test_accum_for_delay(4.9, -10.0);
    let mut steps = [0.0; STEPS];
    steps[step_of(4.25).unwrap()] = 1e-10;
    acc.scatter(&Scattered { steps });
    assert_eq!(acc.strongest_delay_ms(), 4.9);
}
