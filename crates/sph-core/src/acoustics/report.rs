//! Spatial Clarity C50 maps, surface labels, reverberation targets, and plain-language tips.

use super::{
    barrier_loss_db, db, dir_mean, dist, dot, lerp3, mid, p3, safe_room, sub, unit3, Acoustics, Bands, EarlyReflection,
    Scene, Surface, WallDetour, AIR_M, B2K, B4K, BANDS_HZ, C, FLOOR, MID, PANELS, PANEL_Z_M, RUG, SOFA, V3, WALLS,
};
use crate::planner::{speaker_axis_3d, LabTopic, Layout, ObjectKind, PlannedSpeaker, Tip, TipKind, Wall};
use crate::sim::directivity;
use crate::units::len;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

/// How far a seat should be from a diffuser that works from `from_hz` up, m. Cox and D'Antonio
/// (*Acoustic Absorbers and Diffusers*, 2nd ed., 2009, p. 46) recommend at least three
/// wavelengths, which they put at 3 m for diffusers that work from 300 to 500 Hz up. So it is 3 m
/// up to the 500 Hz octave band, and for each octave higher half of that, as the wavelength is.
fn diffuser_distance_m(from_hz: f64) -> f64 {
    3.0 * (500.0 / from_hz).min(1.0)
}

/// What the clarity map needs of the room: per main speaker its position and aim, and per band
/// the Eyring reverberation time and effective absorption area `A_eff = 0.161·V/T = −S ln(1−ᾱ_s) + A_vol`, m².
struct ClarityModel {
    scene: Scene,
    detour: WallDetour,
    sources: Vec<(V3, V3)>,
    rt: Bands,
    a_eff: Bands,
    norm_g: Bands,
}

impl ClarityModel {
    fn new(layout: &Layout) -> Self {
        let mut scene = Scene::new(layout);
        let room = safe_room(layout.room);
        let seat_pt = room.clamp(layout.seat, 0.05);
        let frame = layout.aim_frame();
        let sources: Vec<(V3, V3)> = layout
            .speakers
            .iter()
            .filter(|sp| sp.is_active_main())
            .map(|sp| {
                let clamped = PlannedSpeaker { pos: room.clamp(sp.pos, 0.02), ..*sp };
                let s = p3(clamped.pos);
                let ax = speaker_axis_3d(room, seat_pt, frame, &clamped);
                (s, [ax.0, ax.1, ax.2])
            })
            .collect();
        for (s, _) in &sources {
            scene.make_room_for(*s);
        }
        scene.make_room_for(p3(seat_pt));
        let rt = scene.eyring();
        let v = scene.volume();
        let a_eff = std::array::from_fn(|b| 0.161 * v / rt[b].max(1e-6));
        let detour = WallDetour::new(scene.dims);
        Self { scene, detour, sources, rt, a_eff, norm_g: dir_mean() }
    }

    /// Clarity C50 in the mids (mean of 500 Hz and 1 kHz, dB) for ears at `r`, all main speakers
    /// playing; NaN inside furniture that reaches above the ears.
    fn c50_at(&self, r: V3) -> f64 {
        if self.sources.is_empty()
            || !self.scene.shape.contains_xy(r[0], r[1])
            || !self.scene.dims.fits_under_ceiling(r[0], r[1], r[2], 0.02)
            || self.scene.obstacles.iter().any(|ob| ob.contains(r))
        {
            return f64::NAN;
        }
        let mut early = [0.0; MID.len()];
        let mut late = [0.0; MID.len()];
        for &(s, axis) in &self.sources {
            let d = dist(s, r).max(0.1);
            let wall = self.detour.detour_m(s, r);
            let d_arr = d + wall.unwrap_or(0.0);
            let theta = dot(unit3(sub(r, s)), axis).clamp(-1.0, 1.0).acos();
            let total_delta = self.scene.shadow_delta(s, r, wall, None);
            for (k, b) in MID.into_iter().enumerate() {
                let decay = 13.82 / self.rt[b].max(0.05);
                let reverb = 4.0 / self.a_eff[b].max(1e-6);
                let g = directivity(BANDS_HZ[b], theta).powi(2) / self.norm_g[b];
                let loss = if total_delta > 0.0 { barrier_loss_db(total_delta, BANDS_HZ[b]) } else { 0.0 };
                early[k] += g / (4.0 * PI * d_arr * d_arr) * (-AIR_M[b] * d_arr).exp() * 10f64.powf(-loss / 10.0);
                let at_direct = (-decay * d_arr / C).exp();
                let after_50 = (-decay * 0.05).exp();
                early[k] += reverb * at_direct * (1.0 - after_50);
                late[k] += reverb * at_direct * after_50;
            }
        }
        let mut sum = 0.0;
        for k in 0..MID.len() {
            sum += db(early[k] / late[k].max(1e-30));
        }
        sum / MID.len() as f64
    }
}

/// Clarity C50 in the mids (dB) if you sat at each cell `(xs[i], ys[j])` (row-major, row 0 at
/// the front wall) with your ears at the seat's height; and at the seat itself. `None` if cancelled.
pub fn clarity_map(layout: &Layout, xs: &[f64], ys: &[f64], cancel: &AtomicBool) -> Option<(Vec<f64>, f64)> {
    clarity_map_at_z(layout, None, xs, ys, cancel)
}

/// Like [`clarity_map`], but evaluates horizontal cells at an explicit `slice_z` height (m)
/// without mutating the physical seat position or clamping upper slices to the seat's eave height.
pub fn clarity_map_at_z(
    layout: &Layout,
    slice_z: Option<f64>,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<(Vec<f64>, f64)> {
    let model = ClarityModel::new(layout);
    let room = safe_room(layout.room);
    let seat = room.clamp(layout.seat, 0.05);
    let eval_z = slice_z.map(|z| z.clamp(0.05, (room.max_height() - 0.05).max(0.05))).unwrap_or(seat.z);
    let mut values = vec![f64::NAN; xs.len() * ys.len()];
    for (j, &y) in ys.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (i, &x) in xs.iter().enumerate() {
            if room.fits_under_ceiling(x, y, eval_z, 0.05) {
                values[j * xs.len() + i] = model.c50_at([x, y, eval_z]);
            }
        }
    }
    Some((values, model.c50_at(p3(seat))))
}

/// Vertical cross-section clarity C50 map (dB) at fixed `x` across `(ys[i], zs[j])` (row-major).
pub fn clarity_side_map(
    layout: &Layout,
    x: f64,
    ys: &[f64],
    zs: &[f64],
    cancel: &AtomicBool,
) -> Option<(Vec<f64>, f64)> {
    clarity_side_map_axis(layout, x, false, ys, zs, cancel)
}

/// Vertical cross-section clarity C50 map (dB) at fixed `y` across `(xs[i], zs[j])` (row-major).
pub fn clarity_side_map_y(
    layout: &Layout,
    y: f64,
    xs: &[f64],
    zs: &[f64],
    cancel: &AtomicBool,
) -> Option<(Vec<f64>, f64)> {
    clarity_side_map_axis(layout, y, true, xs, zs, cancel)
}

fn clarity_side_map_axis(
    layout: &Layout,
    fixed: f64,
    fixed_y: bool,
    us: &[f64],
    zs: &[f64],
    cancel: &AtomicBool,
) -> Option<(Vec<f64>, f64)> {
    let model = ClarityModel::new(layout);
    let room = safe_room(layout.room);
    let seat = room.clamp(layout.seat, 0.05);
    let mut values = vec![f64::NAN; us.len() * zs.len()];
    for (j, &z) in zs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (i, &u) in us.iter().enumerate() {
            let (x, y) = if fixed_y { (u, fixed) } else { (fixed, u) };
            if room.contains_xy(x, y) && z > 0.0 && room.fits_under_ceiling(x, y, z, 0.02) {
                values[j * us.len() + i] = model.c50_at([x, y, z]);
            }
        }
    }
    Some((values, model.c50_at(p3(seat))))
}

/// The recommended reverberation time in the mids for a listening room of `volume` m³: (low, high), s.
pub fn rt_target(volume: f64) -> (f64, f64) {
    let t = 0.25 * (volume.max(10.0) / 100.0).cbrt();
    ((t - 0.05).max(0.15), (t * 2.0).max(0.4))
}

fn speaker_label(layout: &Layout, idx: usize) -> String {
    if let Some(custom) = layout.speaker_custom_name(idx) {
        return custom.to_string();
    }
    let Some(sp) = layout.speakers.get(idx) else { return "a speaker".into() };
    let same = layout.speakers.iter().filter(|s| s.role == sp.role).count();
    if same > 1 {
        let ord = layout.speakers[..idx].iter().filter(|s| s.role == sp.role).count() + 1;
        format!("the {} speaker {ord}", sp.role.name())
    } else {
        format!("the {} speaker", sp.role.name())
    }
}

fn object_label(layout: &Layout, k: usize) -> String {
    let Some(o) = layout.objects.get(k) else { return "something".into() };
    if let Some(custom) = layout.object_custom_name(k) {
        return custom.to_string();
    }
    // A treatment piece with a panel type goes by the type's name.
    let built_in = || if o.is_overhead() { o.display_name() } else { o.kind.name().to_lowercase() };
    layout.panel_type_of(o).map_or_else(built_in, |t| t.label())
}

fn surface_label(layout: &Layout, s: Surface, material: &str) -> String {
    match s {
        Surface::Wall(w) => {
            let wall = w.name();
            if material == PANELS.name {
                format!("panel on the {wall}")
            } else {
                wall.to_string()
            }
        }
        Surface::Bay => {
            if material == PANELS.name {
                "panel on the bay window".into()
            } else {
                "bay window".into()
            }
        }
        Surface::Floor => {
            if material == RUG.name {
                "rug".into()
            } else if material == FLOOR.name {
                "floor".into()
            } else {
                "carpet".into()
            }
        }
        Surface::Ceiling => "ceiling".into(),
        Surface::Object { index, top } => {
            let name = object_label(layout, index);
            // A ceiling panel or ceiling soffit is met from below or at its edges.
            if layout.objects.get(index).is_some_and(|o| o.is_overhead()) {
                name
            } else if top {
                format!("{name} top")
            } else if layout.objects.get(index).is_some_and(|o| o.kind == ObjectKind::Tv) {
                if layout.object_custom_name(index).is_some() {
                    format!("{name} screen")
                } else {
                    "TV screen".into()
                }
            } else if layout.objects.get(index).is_some_and(|o| o.kind == ObjectKind::Wall) {
                name
            } else if let Some(wall) = surface_wall(layout, s) {
                // A panel mounted on a wall is met on its front face: shown with the walls.
                format!("{name} on the {}", wall.name())
            } else {
                format!("side of the {name}")
            }
        }
    }
}

/// A short description of where a reflection comes from: "desk top", "rug", "left wall".
pub fn describe_surface(layout: &Layout, r: &EarlyReflection) -> String {
    surface_label(layout, r.surface, r.material)
}

/// The wall a reflection off `surface` belongs to: the wall itself, or the wall that the wall
/// panel it bounced off is mounted on ([`crate::mounting::backing_wall`]). `None` for the floor,
/// the ceiling, a bay's pane, a ceiling panel and anything that stands free in the room.
pub fn surface_wall(layout: &Layout, surface: Surface) -> Option<Wall> {
    match surface {
        Surface::Wall(wall) => Some(wall),
        Surface::Object { index, .. } => {
            let o = layout.objects.get(index)?;
            let room = super::scene::safe_room(layout.room);
            crate::mounting::backing_wall(room, o).or_else(|| {
                crate::planner::angled_wall_backing(room, o).map(|seg| super::scene::wall_from_side(seg.side))
            })
        }
        Surface::Bay | Surface::Floor | Surface::Ceiling => None,
    }
}

/// Plain-language hints from the simulation, most important first (at most 4).
pub(super) fn tips(layout: &Layout, scene: &Scene, a: &Acoustics) -> Vec<Tip> {
    let mut items: Vec<(f64, Tip)> = Vec::new();
    if a.speakers.is_empty() {
        return Vec::new();
    }
    push_occlusion_and_furniture_tips(layout, a, &mut items);
    push_diffuser_tip(layout, scene, &mut items);
    push_reverb_tips(layout, scene, a, &mut items);
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.into_iter().take(4).map(|(_, t)| t).collect()
}

fn push_occlusion_and_furniture_tips(layout: &Layout, a: &Acoustics, items: &mut Vec<(f64, Tip)>) {
    use crate::planner::{TipAction, TipSegment, TipSpotlight};
    for s in &a.speakers {
        let sp_line = layout
            .speakers
            .get(s.speaker)
            .map(|sp| vec![TipSegment::line(sp.pos.x, sp.pos.y, layout.seat.x, layout.seat.y)])
            .unwrap_or_default();
        if s.wall_blocked {
            items.push((
                98.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "A wall blocks {}: the treble arrives {:.0} dB weaker. Move it or the seat into line of sight.",
                        speaker_label(layout, s.speaker),
                        s.shadow_db[B4K],
                    ),
                    "There is no direct path around the room corner. Midrange and treble diffract around it weakly, \
                     dulling the sound and collapsing the stereo image.",
                )
                .with_topic(LabTopic::BassVsObjects)
                .with_spotlight(TipSpotlight {
                    seat: true,
                    speakers: vec![s.speaker],
                    segments: sp_line.clone(),
                    ..Default::default()
                })
                .with_action(TipAction::ShowSpeakerMap { speaker: s.speaker }),
            ));
        }
        for (j, &k) in s.blocked_by.iter().enumerate() {
            let below = s.clear_below_m.get(j).copied().unwrap_or(0.0);
            let hung = layout.objects.get(k).is_some_and(|o| o.is_ceiling_panel());
            let fix = if hung {
                "hang it closer to the ceiling (a smaller air gap) or move it out of the line".to_string()
            } else if below > 0.15 {
                format!("keep it lower than {} or move it out of the line", len(below))
            } else {
                "move it out of the line between them".to_string()
            };
            items.push((
                95.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "The {} blocks {}: the treble arrives {:.0} dB weaker. {}.",
                        object_label(layout, k),
                        speaker_label(layout, s.speaker),
                        s.shadow_db[B4K],
                        capitalise(&fix)
                    ),
                    format!(
                        "It {} between the speaker and your ears. The bass bends round it, the treble does not, \
                         which dulls the sound and blurs the image.",
                        if hung { "hangs" } else { "stands" }
                    ),
                )
                .with_topic(LabTopic::BassVsObjects)
                .with_spotlight(TipSpotlight {
                    seat: true,
                    speakers: vec![s.speaker],
                    objects: vec![k],
                    segments: sp_line.clone(),
                    ..Default::default()
                })
                .with_action(TipAction::SelectObject {
                    object: k,
                    open_props: true,
                    label: format!("Select {}", layout.object_display_name(k)),
                }),
            ));
        }
    }
    let mut worst: Option<&EarlyReflection> = None;
    for s in &a.speakers {
        for r in &s.reflections {
            let not_furniture = matches!(r.surface, Surface::Object { index, .. }
                if layout.objects.get(index).is_some_and(|o| o.kind.is_treatment() || o.kind.is_opening()));
            if matches!(r.surface, Surface::Object { .. })
                && !not_furniture
                && r.delay_ms < 15.0
                && r.level_db[B2K] > -8.0
                && worst.is_none_or(|w| r.level_db[B2K] > w.level_db[B2K])
            {
                worst = Some(r);
            }
        }
    }
    if let Some(r) = worst {
        let where_ = surface_label(layout, r.surface, r.material);
        let rel_db = r.level_db[B2K];
        let rel_phrase = if rel_db <= -0.5 {
            format!("{:.0} dB below the direct sound", -rel_db)
        } else if rel_db >= 0.5 {
            format!("{:.0} dB above the direct sound", rel_db)
        } else {
            "as loud as the direct sound".to_string()
        };
        let obj_idx = match r.surface {
            Surface::Object { index, .. } => Some(index),
            _ => None,
        };
        let segments = layout
            .speakers
            .get(r.speaker)
            .map(|sp| {
                vec![
                    TipSegment::line(sp.pos.x, sp.pos.y, r.point.x, r.point.y),
                    TipSegment::line(r.point.x, r.point.y, layout.seat.x, layout.seat.y),
                ]
            })
            .unwrap_or_default();
        let mut tip = Tip::new(
            TipKind::Warn,
            format!(
                "The {where_} reflects {} {rel_phrase}, {:.1} ms late. Move it or cover it with something soft.",
                speaker_label(layout, r.speaker),
                r.delay_ms,
            ),
            "A reflection this strong and this early adds a comb filter: regularly spaced peaks and dips that \
             colour the treble.",
        )
        .with_topic(LabTopic::DeskConsoleBounce)
        .with_spotlight(TipSpotlight {
            seat: true,
            speakers: vec![r.speaker],
            objects: obj_idx.into_iter().collect(),
            point: Some((r.point.x, r.point.y)),
            segments,
            badge: "Reflection".into(),
            ..Default::default()
        });
        if let Some(k) = obj_idx {
            tip = tip.with_action(TipAction::SelectObject {
                object: k,
                open_props: true,
                label: format!("Select {}", layout.object_display_name(k)),
            });
        }
        items.push((85.0, tip));
    }
}

/// Whether a wall stands between `a` and `b`: one of the room, or one placed in it.
fn walled_off(layout: &Layout, scene: &Scene, a: V3, b: V3) -> bool {
    scene.wall_blocked(a, b)
        || scene.header_blocked(a, b)
        || scene.obstacles.iter().any(|o| {
            // A hair wider than drawn, so that two walls that touch leave no gap.
            let (lo, hi) = ([o.lo[0] - 1e-6, o.lo[1] - 1e-6, o.lo[2]], [o.hi[0] + 1e-6, o.hi[1] + 1e-6, o.hi[2]]);
            layout.objects.get(o.object).is_some_and(|w| w.kind == ObjectKind::Wall)
                && super::obb::obb_detour_m(a, b, lo, hi, o.yaw_rad).is_some()
        })
}

/// Distance from `seat` to the nearest part of the box `[lo, hi]` that no wall hides, m; `None`
/// where walls hide all of it. Where its nearest point is hidden, it looks at points of the box up
/// to 10 cm apart.
fn distance_in_view(layout: &Layout, scene: &Scene, seat: V3, lo: V3, hi: V3, yaw: f64) -> Option<f64> {
    use super::obb::{obb_nearest, obb_point};
    // From just inside the piece: its back can lie in the very plane of the wall.
    let in_view = |p: V3| !walled_off(layout, scene, seat, lerp3(p, lerp3(lo, hi, 0.5), 0.01));
    let nearest = obb_nearest(seat, lo, hi, yaw);
    if in_view(nearest) {
        return Some(dist(seat, nearest));
    }
    let n: [usize; 3] = std::array::from_fn(|i| ((hi[i] - lo[i]) / 0.1).ceil().clamp(2.0, 40.0) as usize);
    let part = |i: usize, axis: usize| i as f64 / n[axis] as f64;
    (0..=n[0])
        .flat_map(|i| (0..=n[1]).flat_map(move |j| (0..=n[2]).map(move |k| (i, j, k))))
        .filter(|&(i, j, k)| i == 0 || i == n[0] || j == 0 || j == n[1] || k == 0 || k == n[2])
        .map(|(i, j, k)| obb_point([part(i, 0), part(j, 1), part(k, 2)], lo, hi, yaw))
        .filter(|&p| in_view(p))
        .map(|p| dist(seat, p))
        .min_by(f64::total_cmp)
}

/// Says when the seat is closer than [`diffuser_distance_m`] to a piece whose type is a diffuser
/// ([`crate::panel_type::PanelType::diffuser_from_hz`]): the one it is closest to for its
/// distance. A ceiling panel gets no note, as the seat cannot be moved away from the ceiling,
/// nor does a piece behind a wall.
fn push_diffuser_tip(layout: &Layout, scene: &Scene, items: &mut Vec<(f64, Tip)>) {
    use crate::planner::{TipAction, TipSpotlight};
    let room = safe_room(layout.room);
    let seat = p3(room.clamp(layout.seat, 0.05));
    let closest = layout
        .objects
        .iter()
        .enumerate()
        // Ceiling panels get no note; a ceiling-wall corner soffit can still be sat farther from.
        .filter(|(_, o)| !o.disabled && !o.is_ceiling_panel())
        .filter_map(|(k, o)| {
            let from_hz = layout.panel_type_of(o)?.diffuser_from_hz()?;
            let (lo, hi) = crate::mounting::mounting(room, o).panel;
            Some((k, from_hz, distance_in_view(layout, scene, seat, lo, hi, o.yaw_rad())?))
        })
        .filter(|&(_, from_hz, distance)| distance < diffuser_distance_m(from_hz))
        .min_by(|a, b| (a.2 / diffuser_distance_m(a.1)).total_cmp(&(b.2 / diffuser_distance_m(b.1))));
    let Some((k, from_hz, distance)) = closest else { return };
    let rec = diffuser_distance_m(from_hz);
    let detail = if from_hz < 500.0 {
        format!(
            "Close to a diffuser the sound from its parts has not yet blended, which can colour the tone. The \
             distance goes by the lowest octave band in which it scatters 0.30 or more, here {from_hz:.0} Hz, capped at \
             {}.",
            len(rec),
        )
    } else {
        format!(
            "Close to a diffuser the sound from its parts has not yet blended, which can colour the tone. The \
             distance goes by the lowest octave band in which it scatters 0.30 or more, here {from_hz:.0} Hz: a \
             diffuser that only scatters higher frequencies can be closer.",
        )
    };
    items.push((
        52.0,
        Tip::new(
            TipKind::Info,
            format!(
                "The seat is {} from the diffuser ({}). About {} or more is recommended.",
                len(distance),
                object_label(layout, k),
                len(rec)
            ),
            detail,
        )
        .with_topic(LabTopic::AbsorptionVsDiffusion)
        .with_spotlight(TipSpotlight { seat: true, objects: vec![k], ..Default::default() })
        .with_action(TipAction::SelectObject {
            object: k,
            open_props: true,
            label: format!("Select {}", layout.object_display_name(k)),
        }),
    ));
}

fn push_reverb_tips(layout: &Layout, scene: &Scene, a: &Acoustics, items: &mut Vec<(f64, Tip)>) {
    use crate::planner::{TipAction, TipSpotlight};
    let rt = a.rt_mid();
    let (lo, hi) = rt_target(a.volume_m3);
    if rt > hi {
        let mut ideas = Vec::new();
        let floor_a = scene.floor.alpha;
        let suggest_rug = scene.rugs.is_empty() && !layout.floor_covering.treats_floor_reflection();
        if suggest_rug {
            let area = 2.8_f64.min(0.3 * scene.dims.width * scene.dims.length);
            let after = scene.eyring_with(std::array::from_fn(|b| area * (scene.rug.alpha[b] - floor_a[b])), 0.0);
            ideas.push(format!("a rug → {:.2} s", mid(&after)));
        }
        if !layout.objects.iter().any(|o| !o.disabled && (o.kind == ObjectKind::Sofa || o.kind == ObjectKind::Bed)) {
            let (exposed, footprint) = (6.73, 1.8);
            let after = scene.eyring_with(
                std::array::from_fn(|b| exposed * SOFA.alpha[b] - footprint * floor_a[b]),
                exposed - footprint,
            );
            ideas.push(format!("a sofa → {:.2} s", mid(&after)));
        }
        let panel_area =
            4.0 * crate::planner::PANEL_WIDTH_M * (PANEL_Z_M.1.min(scene.dims.mean_height()) - PANEL_Z_M.0).max(0.0);
        let after = scene.eyring_with(std::array::from_fn(|b| panel_area * (PANELS.alpha[b] - WALLS.alpha[b])), 0.0);
        ideas.push(format!("four panels at the reflection points → {:.2} s", mid(&after)));
        let action = if suggest_rug {
            TipAction::AddObject { kind: ObjectKind::Rug, label: "+ Add rug".into() }
        } else {
            TipAction::TreatReflections
        };
        items.push((
            if rt > 1.5 * hi { 80.0 } else { 60.0 },
            Tip::new(
                TipKind::Warn,
                format!("The room is lively: {rt:.2} s in the mids, target {lo:.2}–{hi:.2} s. Add soft furnishings."),
                format!(
                    "A long decay smears detail and speech. Predicted mid-band reverberation time with: {}.",
                    ideas.join("; ")
                ),
            )
            .with_topic(LabTopic::WhyRugsMissBass)
            .with_action(action),
        ));
    } else if rt < lo {
        items.push((
            55.0,
            Tip::new(
                TipKind::Info,
                format!("The room is dry: {rt:.2} s in the mids, target {lo:.2}–{hi:.2} s. Remove some absorption."),
                "A very dry room sounds flat and closed-in. Bookshelves or diffusers keep reflections without adding \
                 absorption.",
            )
            .with_topic(LabTopic::AbsorptionVsDiffusion),
        ));
    } else {
        items.push((
            30.0,
            Tip::new(
                TipKind::Good,
                format!("Reverberation {rt:.2} s in the mids: on target ({lo:.2}–{hi:.2} s)."),
                format!("Clarity C50 at the seat: {:+.0} dB.", mid(&a.c50)),
            )
            .with_topic(LabTopic::FastLateEcho),
        ));
    }
    let bass = a.rt60[0];
    if bass > 1.6 * rt && bass > hi {
        items.push((
            50.0,
            Tip::new(
                TipKind::Info,
                format!(
                    "125 Hz decays {bass:.2} s, {:.1}× longer than the mids. Bass traps in the corners help.",
                    bass / rt.max(1e-6)
                ),
                "Thin absorbers (rugs, curtains) don't work this low. Thick porous or membrane traps in the corners, \
                 where every mode has a pressure maximum, do.",
            )
            .with_topic(LabTopic::WhyRugsMissBass)
            .with_spotlight(TipSpotlight { freq_hz: Some(125.0), badge: "125 Hz decay".into(), ..Default::default() })
            .with_action(TipAction::AddObject { kind: ObjectKind::Soffit, label: "+ Bass trap".into() }),
        ));
    } else if a.rt60[B4K] < 0.6 * rt && rt > 0.0 {
        items.push((
            45.0,
            Tip::new(
                TipKind::Info,
                format!("The treble decays much faster than the mids ({:.2} s at 4 kHz vs {rt:.2} s).", a.rt60[B4K]),
                "Many thin absorbers take out only the treble, which makes a room sound dull. Thicker panels or \
                 diffusers absorb more evenly.",
            )
            .with_topic(LabTopic::AbsorptionVsDiffusion),
        ));
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
}
