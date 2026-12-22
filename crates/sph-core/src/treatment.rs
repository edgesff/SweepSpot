//! Acoustic treatment components (soffit bass traps and 5/10/15 cm porous panels):
//! octave-band absorption for 3D ray tracing, continuous low-frequency porous-layer absorption,
//! Morse & Ingard position-dependent modal bass damping, and wall-reflection coverage.

use crate::acoustics::Material;
use crate::panel_type::{panel_type_of, PanelType};
use crate::planner::{ObjectKind, RoomObject, Wall};
use crate::room::{ModalModel, Point3, RoomDims, SlopeWall};
use std::f64::consts::PI;

/// Floor-to-ceiling broadband porous soffit / corner bass trap (~42 cm deep).
pub const SOFFIT_MAT: Material =
    Material { name: "Soffit bass trap", alpha: [0.88, 0.98, 0.99, 0.97, 0.94, 0.90], scattering: 0.15 };

/// Standard 5 cm (2") porous mineral-wool / fiberglass acoustic panel.
pub const PANEL_5_MAT: Material =
    Material { name: "5 cm acoustic panel", alpha: [0.20, 0.55, 0.90, 0.98, 0.96, 0.94], scattering: 0.10 };

/// Standard 10 cm (4") broadband porous acoustic panel.
pub const PANEL_10_MAT: Material =
    Material { name: "10 cm acoustic panel", alpha: [0.48, 0.85, 0.99, 0.99, 0.97, 0.95], scattering: 0.10 };

/// Deep 15 cm (6") broadband / upper-bass porous acoustic panel.
pub const PANEL_15_MAT: Material =
    Material { name: "15 cm acoustic panel", alpha: [0.72, 0.95, 0.99, 0.99, 0.97, 0.95], scattering: 0.10 };

/// Name of the material of a porous panel that is not 5, 10 or 15 cm thick
/// ([`material_for_thickness`]).
pub const OTHER_THICKNESS_NAME: &str = "Acoustic panel, other thickness";

/// Wall-flush tolerance (m): a treatment face within this distance of a wall counts as mounted on it.
pub(crate) const WALL_FLUSH_M: f64 = 0.035;
/// Nominal ear-height centre for wall-hung acoustic panels, m.
const PANEL_CENTER_Z_M: f64 = 1.10;

/// Where a treatment piece sits relative to the room boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreatmentZone {
    Corner,
    Wall,
    Freestanding,
    /// A panel under the ceiling.
    Ceiling,
    /// A horizontal soffit bass trap along a ceiling–wall corner.
    CeilingCorner,
}

/// Octave-band material for a treatment [`ObjectKind`], or `None` for non-treatment objects.
pub const fn material_for(kind: ObjectKind) -> Option<&'static Material> {
    match kind {
        ObjectKind::Soffit => Some(&SOFFIT_MAT),
        ObjectKind::Panel5 => Some(&PANEL_5_MAT),
        ObjectKind::Panel10 => Some(&PANEL_10_MAT),
        ObjectKind::Panel15 => Some(&PANEL_15_MAT),
        _ => None,
    }
}

/// The built-in 5/10/15 cm panels: thickness (m), the frequency at which the bass curve
/// reaches half its top value (Hz), that top value, and the octave-band material.
const PANEL_POINTS: [(f64, f64, f64, &Material); 3] =
    [(0.05, 235.0, 0.98, &PANEL_5_MAT), (0.10, 128.0, 0.99, &PANEL_10_MAT), (0.15, 80.0, 0.99, &PANEL_15_MAT)];

/// `(f0, a_max)` of the bass curve of a porous panel `thickness_m` thick: between the built-in
/// 5, 10 and 15 cm panels, interpolated in log-thickness (`f0` in log-frequency); thinner than
/// 5 cm or thicker than 15 cm, `f0` in proportion to 1 / thickness from the nearest of them.
/// The top value is the built-in panels' own, so that the curve passes through them: 0.98 up to
/// 5 cm, rising to 0.99 at 10 cm, and 0.99 from there.
fn panel_curve_for_thickness(thickness_m: f64) -> (f64, f64) {
    let t = thickness_m.max(1e-3);
    let (first, last) = (PANEL_POINTS[0], PANEL_POINTS[2]);
    if t <= first.0 {
        return (first.1 * first.0 / t, first.2);
    }
    if t >= last.0 {
        return (last.1 * last.0 / t, last.2);
    }
    let k = if t < PANEL_POINTS[1].0 { 0 } else { 1 };
    let (a, b) = (PANEL_POINTS[k], PANEL_POINTS[k + 1]);
    let u = (t / a.0).ln() / (b.0 / a.0).ln();
    (a.1 * (b.1 / a.1).powf(u), a.2 + u * (b.2 - a.2))
}

/// Low-frequency absorption coefficient `α(f)` of a porous panel `thickness_m` thick that is
/// not one of the built-in 5/10/15 cm panels: the built-in curves continued to other
/// thicknesses, not a measured value.
pub fn lf_alpha_for_thickness(thickness_m: f64, f_hz: f64) -> f64 {
    if !f_hz.is_finite() || f_hz <= 0.0 || !thickness_m.is_finite() {
        return 0.0;
    }
    let (f0, a_max) = panel_curve_for_thickness(thickness_m);
    let r = (f_hz / f0).powi(2);
    (a_max * r / (1.0 + r)).clamp(0.0, 0.99)
}

/// Octave-band material of a porous panel `thickness_m` thick that is not one of the built-in
/// 5/10/15 cm panels: the built-in materials continued to other thicknesses, not a measured
/// value. Between 5 and 15 cm each band is interpolated in log-thickness; a thinner panel has
/// the 5 cm bands lowered as its bass curve is lower at the band's centre
/// ([`lf_alpha_for_thickness`]); a thicker one has the 15 cm bands. The scattering is that of
/// the nearest built-in panel; the name is [`OTHER_THICKNESS_NAME`], so that these panels get a
/// row of their own in the absorption list.
pub fn material_for_thickness(thickness_m: f64) -> Material {
    let t = if thickness_m.is_finite() { thickness_m.max(1e-3) } else { PANEL_POINTS[1].0 };
    let nearest = *material_for(ObjectKind::wall_panel_for_thickness(t)).unwrap_or(&PANEL_10_MAT);
    let (first, last) = (PANEL_POINTS[0], PANEL_POINTS[2]);
    let alpha = if t <= first.0 {
        std::array::from_fn(|b| {
            let fc = crate::acoustics::BANDS_HZ[b];
            let ratio = lf_alpha_for_thickness(t, fc) / lf_alpha_for_thickness(first.0, fc).max(1e-9);
            first.3.alpha[b] * ratio.clamp(0.0, 1.0)
        })
    } else if t >= last.0 {
        last.3.alpha
    } else {
        let k = if t < PANEL_POINTS[1].0 { 0 } else { 1 };
        let (a, b) = (PANEL_POINTS[k], PANEL_POINTS[k + 1]);
        let u = (t / a.0).ln() / (b.0 / a.0).ln();
        std::array::from_fn(|i| a.3.alpha[i] + u * (b.3.alpha[i] - a.3.alpha[i]))
    };
    Material { name: OTHER_THICKNESS_NAME, alpha, ..nearest }
}

/// Octave-band material of the treatment object `o`: its panel type's absorption if it has one
/// of `types` ([`panel_type_of`]), with the name and scattering of the built-in material of its
/// kind; else that built-in material. A ceiling panel with a thickness of its own
/// ([`RoomObject::thickness`]) and no panel type has the material of that thickness
/// ([`material_for_thickness`]). A ceiling panel's bands are never below the bare ceiling's.
/// `None` for non-treatment objects.
pub fn material_of(o: &RoomObject, types: &[PanelType]) -> Option<Material> {
    let built_in = match o.thickness_override() {
        Some(t) => material_for_thickness(t),
        None => *material_for(o.kind)?,
    };
    let typed = panel_type_of(types, o).and_then(PanelType::octave_alpha);
    let mut mat = typed.map_or(built_in, |alpha| Material { alpha, ..built_in });
    if o.is_ceiling_panel() {
        // A panel on the ceiling never absorbs less than the ceiling it covers: the ceiling's own
        // low-frequency absorption is still there behind a thin panel.
        for (a, bare) in mat.alpha.iter_mut().zip(crate::acoustics::CEILING.alpha) {
            *a = a.max(bare);
        }
    }
    Some(mat)
}

/// Highest a treatment piece can reach under a ceiling `max_h`, m: 2 cm under it.
pub fn ceiling_limit(max_h: f64) -> f64 {
    (max_h - 0.02).max(0.10)
}

/// Highest a wall panel `height_m` tall can have its bottom edge under a ceiling `max_h`, m
/// above the floor: where its top reaches 2 cm under the ceiling.
pub fn panel_bottom_max(height_m: f64, max_h: f64) -> f64 {
    let ceil = ceiling_limit(max_h);
    (ceil - height_m.clamp(0.10, ceil)).max(0.0)
}

/// Highest the bottom edge of the wall panel or vertical soffit trap `o` can be set in `room`, m
/// above the floor ([`RoomObject::bottom`]).
pub fn panel_bottom_limit(room: RoomDims, o: &RoomObject) -> f64 {
    let c = o.clamped(room);
    let (x0, y0, x1, y1) = if c.is_wall_panel() {
        let (lo, hi) = crate::mounting::mounting(room, &c).solid;
        (lo[0], lo[1], hi[0], hi[1])
    } else {
        (c.x, c.y, c.x + c.w, c.y + c.d)
    };
    panel_bottom_max(c.height(), room.min_ceiling_over_rect(x0, y0, x1, y1))
}

/// Vertical `[lo_z, hi_z]` bounds of a treatment object inside a room with ceiling `max_h`, m.
/// Wall panels default to ear height when `bottom` is `None`; vertical soffit traps default to
/// resting on the floor (`0.0`) and honor `bottom` when set.
pub fn z_bounds(kind: ObjectKind, height_m: f64, bottom: Option<f64>, max_h: f64) -> (f64, f64) {
    let ceil = ceiling_limit(max_h);
    let h = height_m.clamp(0.10, ceil);
    if kind.is_wall_panel() {
        let auto = PANEL_CENTER_Z_M - 0.5 * h;
        let lo = bottom.filter(|b| b.is_finite()).unwrap_or(auto).clamp(0.0, (ceil - h).max(0.0));
        (lo, (lo + h).min(ceil))
    } else {
        let lo = bottom.filter(|b| b.is_finite()).unwrap_or(0.0).clamp(0.0, (ceil - h).max(0.0));
        (lo, (lo + h).min(ceil))
    }
}

/// 3D bounding box `(lo, hi)` of a treatment object in `room`. A ceiling panel lies flat against
/// the lowest point of the ceiling over it; a ceiling–wall soffit trap hangs flush below it.
pub fn treatment_box(room: RoomDims, o: &RoomObject) -> ([f64; 3], [f64; 3]) {
    let c = o.clamped(room);
    let max_h = room.min_ceiling_over_rect(c.x, c.y, c.x + c.w, c.y + c.d);
    if c.is_ceiling_panel() {
        let lo_z = (max_h - c.panel_thickness_m()).max(0.0);
        return ([c.x, c.y, lo_z], [c.x + c.w, c.y + c.d, max_h]);
    }
    if c.is_ceiling_soffit() {
        let drop = c.height().clamp(0.10, max_h.max(0.10));
        let lo_z = (max_h - drop).max(0.0);
        return ([c.x, c.y, lo_z], [c.x + c.w, c.y + c.d, max_h]);
    }
    let (lo_z, hi_z) = z_bounds(c.kind, c.height(), c.bottom, max_h);
    ([c.x, c.y, lo_z], [c.x + c.w, c.y + c.d, hi_z])
}

/// Which outer/inner wall sides `[left, right, front, back]` the box `[lo, hi]` touches flush.
pub fn flush_walls(room: RoomDims, lo: [f64; 3], hi: [f64; 3]) -> [bool; 4] {
    flush_wall_coords(room, lo, hi).map(|c| c.is_some())
}

/// [`flush_walls`] with where each touched wall is: its fixed coordinate, m.
pub(crate) fn flush_wall_coords(room: RoomDims, lo: [f64; 3], hi: [f64; 3]) -> [Option<f64>; 4] {
    let mut touched = [None; 4];
    // Things are only mounted on walls that run along `x` or `y` (not a bay's angled panes).
    for seg in room.wall_segments().into_iter().filter(|s| s.is_axis()) {
        let (s_lo, s_hi) = seg.span();
        match seg.side {
            SlopeWall::Left => {
                if (lo[0] - seg.coord()).abs() <= WALL_FLUSH_M && hi[1] > s_lo + 0.01 && lo[1] < s_hi - 0.01 {
                    touched[0] = Some(seg.coord());
                }
            }
            SlopeWall::Right => {
                if (hi[0] - seg.coord()).abs() <= WALL_FLUSH_M && hi[1] > s_lo + 0.01 && lo[1] < s_hi - 0.01 {
                    touched[1] = Some(seg.coord());
                }
            }
            SlopeWall::Front => {
                if (lo[1] - seg.coord()).abs() <= WALL_FLUSH_M && hi[0] > s_lo + 0.01 && lo[0] < s_hi - 0.01 {
                    touched[2] = Some(seg.coord());
                }
            }
            SlopeWall::Back => {
                if (hi[1] - seg.coord()).abs() <= WALL_FLUSH_M && hi[0] > s_lo + 0.01 && lo[0] < s_hi - 0.01 {
                    touched[3] = Some(seg.coord());
                }
            }
        }
    }
    touched
}

/// `(exposed_room_area_m2, covered_wall_area_m2)` of a box `[lo, hi]` inside `room`.
pub fn exposed_and_covered_areas(room: RoomDims, lo: [f64; 3], hi: [f64; 3]) -> (f64, f64) {
    let w = (hi[0] - lo[0]).max(0.0);
    let d = (hi[1] - lo[1]).max(0.0);
    let h = (hi[2] - lo[2]).max(0.0);
    let flush = flush_walls(room, lo, hi);
    let ceil = room.min_ceiling_over_rect(lo[0], lo[1], hi[0], hi[1]);
    let mut exposed = 0.0;
    let mut covered_wall = 0.0;
    // Left / Right vertical faces (area d * h)
    for is_flush in [flush[0], flush[1]] {
        if is_flush {
            covered_wall += d * h;
        } else {
            exposed += d * h;
        }
    }
    // Front / Back vertical faces (area w * h)
    for is_flush in [flush[2], flush[3]] {
        if is_flush {
            covered_wall += w * h;
        } else {
            exposed += w * h;
        }
    }
    // Top face (unless flush with ceiling)
    if hi[2] < ceil - 0.04 {
        exposed += w * d;
    }
    // Bottom face (only if elevated off the floor)
    if lo[2] > 0.01 {
        exposed += w * d;
    }
    (exposed, covered_wall)
}

/// `(absorbing_area_m2, covered_ceiling_area_m2, covered_wall_area_m2)` of a ceiling panel that
/// is the box `[lo, hi]` in `room`: its underside and its edge faces absorb (not its top face,
/// nor the sides of an air space above it), and it covers the ceiling over its face (more than
/// the face under a slope). An edge face against a wall covers that much wall instead of
/// absorbing.
pub fn ceiling_panel_areas(room: RoomDims, lo: [f64; 3], hi: [f64; 3]) -> (f64, f64, f64) {
    let w = (hi[0] - lo[0]).max(0.0);
    let d = (hi[1] - lo[1]).max(0.0);
    let t = (hi[2] - lo[2]).max(0.0);
    let [left, right, front, back] = flush_walls(room, lo, hi);
    let mut exposed = w * d;
    let mut covered_wall = 0.0;
    for (is_flush, area) in [(left, d * t), (right, d * t), (front, w * t), (back, w * t)] {
        if is_flush {
            covered_wall += area;
        } else {
            exposed += area;
        }
    }
    (exposed, room.ceiling_area_over_rect(lo[0], lo[1], hi[0], hi[1]).max(w * d), covered_wall)
}

/// Classify whether a treatment piece sits in a corner (two perpendicular walls), along a wall,
/// freestanding in the room, or under the ceiling.
pub fn placement_zone(room: RoomDims, o: &RoomObject) -> TreatmentZone {
    if o.is_ceiling_panel() {
        return TreatmentZone::Ceiling;
    }
    if o.is_ceiling_soffit() {
        return TreatmentZone::CeilingCorner;
    }
    let (lo, hi) = treatment_box(room, o);
    let [l, r, f, b] = flush_walls(room, lo, hi);
    let has_x = l || r;
    let has_y = f || b;
    if has_x && has_y {
        TreatmentZone::Corner
    } else if has_x || has_y {
        TreatmentZone::Wall
    } else {
        TreatmentZone::Freestanding
    }
}

/// Continuous low-frequency absorption coefficient `α(f)` (0..1) for a porous treatment piece,
/// scaling with its physical thickness when resized by the user. A ceiling panel with a
/// thickness of its own ([`RoomObject::thickness`]) absorbs as [`lf_alpha_for_thickness`] says.
pub fn lf_alpha(o: &RoomObject, f_hz: f64) -> f64 {
    if !f_hz.is_finite() || f_hz <= 0.0 || !o.kind.is_treatment() {
        return 0.0;
    }
    if let Some(t) = o.thickness_override() {
        return lf_alpha_for_thickness(t, f_hz);
    }
    let (f0_nom, p, a_max, nom_thick, actual_thick) = match o.kind {
        ObjectKind::Panel5 => (235.0, 2.0, 0.98, 0.05, o.panel_thickness_m().max(0.02)),
        ObjectKind::Panel10 => (128.0, 2.0, 0.99, 0.10, o.panel_thickness_m().max(0.02)),
        ObjectKind::Panel15 => (80.0, 2.0, 0.99, 0.15, o.panel_thickness_m().max(0.02)),
        ObjectKind::Soffit if o.is_ceiling_soffit() => {
            (48.0, 1.6, 0.99, 0.42, (o.height().max(0.1) * o.w.min(o.d).max(0.1)).sqrt())
        }
        ObjectKind::Soffit => (48.0, 1.6, 0.99, 0.42, (o.w.max(0.1) * o.d.max(0.1)).sqrt()),
        _ => return 0.0,
    };
    let f0 = f0_nom * (nom_thick / actual_thick).clamp(0.45, 2.2);
    let r = (f_hz / f0).powf(p);
    (a_max * r / (1.0 + r)).clamp(0.0, 0.99)
}

/// Low-frequency absorption coefficient `α(f)` of the treatment object `o`: from its panel type
/// if it has one of `types` ([`PanelType::bass_alpha`], whatever its size), else [`lf_alpha`].
pub fn lf_alpha_typed(o: &RoomObject, types: &[PanelType], f_hz: f64) -> f64 {
    match panel_type_of(types, o) {
        Some(t) => t.bass_alpha(f_hz),
        None => lf_alpha(o, f_hz),
    }
}

/// [`apply_modal_damping_typed`] with every treatment piece at the built-in values of its kind.
pub fn apply_modal_damping(model: &mut ModalModel, objects: &[RoomObject]) {
    apply_modal_damping_typed(model, objects, &[]);
}

fn axis_nodes(extent_m: f64) -> &'static [f64] {
    if extent_m < 0.25 {
        &[0.5]
    } else if extent_m < 1.5 {
        &[1.0 / 6.0, 0.5, 5.0 / 6.0]
    } else {
        &[0.125, 0.375, 0.625, 0.875]
    }
}
/// Apply Morse & Ingard first-order modal perturbation damping from every active acoustic
/// treatment component in `objects` directly onto `model`'s room modes.
///
/// Each active treatment at position `p_t` with exposed area `S_t` adds
/// `Δδ_m = (c / (16 V)) · S_t · α_t(f_m) · <ψ_m(p_t)²> / Λ_m` (Morse & Ingard §9.5 with
/// Sabine random-incidence admittance `α ≈ 8ξ`), so corner soffit traps sit in every mode's
/// pressure antinode and strongly damp bass ringing, whereas thin 5 cm panels barely affect
/// deep modes and act primarily in the upper bass / midrange.
///
/// Doors and windows on a wall, and a bay's glass panes, count the same way, with their
/// absorption above the wall they replace ([`crate::openings::opening_lf_alpha`]): little for a
/// closed door, a lot for an open one, some for single glazing.
///
/// A treatment piece with one of the panel types `types` absorbs as that type says
/// ([`lf_alpha_typed`]). A wall panel with an air gap behind it is sampled where it stands and
/// absorbs lower in frequency ([`crate::mounting`]). A ceiling panel counts the area of its
/// underside, sampled where it hangs.
pub fn apply_modal_damping_typed(model: &mut ModalModel, objects: &[RoomObject], types: &[PanelType]) {
    let room = model.room;
    enum Absorber<'a> {
        Object(&'a RoomObject),
        Bay(crate::room::Bay),
    }
    // Every absorber as (exposed area, tensor-product quadrature points, the object or bay glass,
    // its panel type, the air gap behind it).
    type Entry<'a> = (f64, Vec<Point3>, Absorber<'a>, Option<&'a PanelType>, f64);
    let absorbers: Vec<Entry<'_>> = objects
        .iter()
        .filter(|o| !o.disabled)
        .filter_map(|o| {
            // A panel with an air gap: the area of the flush panel, sampled where it stands.
            let (area_box, (lo, hi), gap) = if o.kind.is_treatment() {
                let m = crate::mounting::mounting(room, o);
                (m.flush, m.panel, m.gap)
            } else {
                let b = crate::openings::opening_box(room, o)?;
                (b, b, 0.0)
            };
            // Tensor-product midpoint quadrature across the box: exact cosine-squared integration
            // for low-order modes without nodal blind spots on tall wall panels or soffit traps.
            let (us, vs, ws) = (axis_nodes(hi[0] - lo[0]), axis_nodes(hi[1] - lo[1]), axis_nodes(hi[2] - lo[2]));
            let mut samples = Vec::with_capacity(us.len() * vs.len() * ws.len());
            for &u in us {
                for &v in vs {
                    for &w in ws {
                        samples.push(Point3::new(
                            lo[0] + u * (hi[0] - lo[0]),
                            lo[1] + v * (hi[1] - lo[1]),
                            lo[2] + w * (hi[2] - lo[2]),
                        ));
                    }
                }
            }
            let area = if o.is_ceiling_panel() {
                (hi[0] - lo[0]).max(0.0) * (hi[1] - lo[1]).max(0.0)
            } else {
                exposed_and_covered_areas(room, area_box.0, area_box.1).0
            };
            Some((area, samples, Absorber::Object(o), panel_type_of(types, o), gap))
        })
        // Every bay's glass panes, sampled across width and height 2 cm into the room.
        .chain(room.wall_segments().into_iter().filter(|s| s.bay).filter_map(|s| {
            let (mx, my) = (0.5 * (s.x0 + s.x1), 0.5 * (s.y0 + s.y1));
            let b = room.bay_for_point(mx, my)?;
            let (z0, z1) = crate::openings::bay_glass_z(room, mx, my)?;
            let (ts, zs) = (axis_nodes(s.len()), axis_nodes(z1 - z0));
            let mut samples = Vec::with_capacity(ts.len() * zs.len());
            for &t in ts {
                for &z in zs {
                    let (x, y) = (s.x0 + t * (s.x1 - s.x0), s.y0 + t * (s.y1 - s.y0));
                    samples.push(Point3::new(x + 0.02 * s.normal[0], y + 0.02 * s.normal[1], z0 + z * (z1 - z0)));
                }
            }
            Some((s.len() * (z1 - z0), samples, Absorber::Bay(b), None, 0.0))
        }))
        .collect();
    if absorbers.is_empty() || model.modes.is_empty() {
        return;
    }
    let vol = room.volume().max(1.0);
    let coeff = model.c / (16.0 * vol);
    let n_modes = model.modes.len();
    let mut shapes = vec![0.0; n_modes];
    let mut delta_add = vec![0.0; n_modes];

    for (s_eff, samples, abs, panel_type, gap) in absorbers {
        if s_eff <= 1e-4 {
            continue;
        }
        // How far the air gap shifts the piece's bass absorption down in frequency, worked out
        // once for all the modes.
        let gap_scale = match abs {
            Absorber::Object(o) if gap > 0.0 => crate::mounting::scale_of(o, gap),
            _ => 1.0,
        };
        let mut psi2_avg = vec![0.0; n_modes];
        let inv_n = 1.0 / samples.len().max(1) as f64;
        for sp in samples {
            let p = room.clamp(sp, 0.01);
            model.shapes_into(&p, &mut shapes);
            for (acc, &v) in psi2_avg.iter_mut().zip(&shapes) {
                *acc += inv_n * v * v;
            }
        }
        for (mi, m) in model.modes.iter().enumerate() {
            if m.omega <= 1e-6 {
                continue;
            }
            let f_m = m.omega / (2.0 * PI);
            let alpha = match abs {
                Absorber::Object(o) if gap > 0.0 => crate::mounting::lf_alpha_scaled(o, panel_type, gap_scale, f_m),
                Absorber::Object(_) if panel_type.is_some() => panel_type.map_or(0.0, |t| t.bass_alpha(f_m)),
                Absorber::Object(o) if o.kind.is_treatment() => lf_alpha(o, f_m),
                Absorber::Object(o) => crate::openings::opening_lf_alpha(o, f_m),
                Absorber::Bay(b) => crate::openings::bay_lf_alpha(&b, f_m),
            };
            if alpha <= 0.0 {
                continue;
            }
            let coupling = (psi2_avg[mi] / m.lambda.max(1e-6)).min(8.0);
            delta_add[mi] += coeff * s_eff * alpha * coupling;
        }
    }

    for (m, add) in model.modes.iter_mut().zip(delta_add) {
        if m.omega <= 1e-6 || add <= 0.0 {
            continue;
        }
        let max_delta = (6.91_f64 / 0.10).min(0.45 * m.omega);
        m.delta = (m.delta + add).min(max_delta.max(m.delta));
    }
}

/// Effective low-frequency RT60 after treatment damping, s.
/// Equals `model.rt60_s` exactly when no active treatment is present, and scales smoothly down as
/// bass traps increase modal damping over 40–160 Hz.
pub fn effective_lf_rt60(model: &ModalModel) -> f64 {
    let delta0 = 6.91 / model.rt60_s.max(0.05);
    let mut ratio_sum = 0.0;
    let mut count = 0usize;
    for m in &model.modes {
        let f = m.omega / (2.0 * PI);
        if (40.0..=160.0).contains(&f) && m.delta > 1e-6 {
            let base_delta = delta0 * m.damp_factor;
            ratio_sum += (base_delta / m.delta).clamp(0.1, 1.0);
            count += 1;
        }
    }
    if count > 0 {
        (model.rt60_s * (ratio_sum / count as f64)).clamp(0.10, 2.0)
    } else {
        model.rt60_s
    }
}

/// Return the index into `objects` of an active acoustic treatment component covering the wall
/// first-reflection point `(x, y, z)` on `wall` at line coordinate `coord`, if any.
pub fn covers_wall_reflection(
    room: RoomDims,
    objects: &[RoomObject],
    wall: Wall,
    coord: f64,
    x: f64,
    y: f64,
    z: f64,
) -> Option<usize> {
    for (idx, o) in objects.iter().enumerate() {
        if o.disabled || !o.kind.is_treatment() || o.is_ceiling_panel() {
            continue;
        }
        let (lo, hi) = treatment_box(room, o);
        if z < lo[2] - 0.05 || z > hi[2] + 0.05 {
            continue;
        }
        let touches_wall = match wall {
            Wall::Left => (lo[0] - coord).abs() <= WALL_FLUSH_M,
            Wall::Right => (hi[0] - coord).abs() <= WALL_FLUSH_M,
            Wall::Front => (lo[1] - coord).abs() <= WALL_FLUSH_M,
            Wall::Back => (hi[1] - coord).abs() <= WALL_FLUSH_M,
        };
        if !touches_wall {
            continue;
        }
        let covers_along = match wall {
            Wall::Left | Wall::Right => y >= lo[1] - 0.02 && y <= hi[1] + 0.02,
            Wall::Front | Wall::Back => x >= lo[0] - 0.02 && x <= hi[0] + 0.02,
        };
        if covers_along {
            return Some(idx);
        }
    }
    None
}

/// The active treatment piece that treats a wall reflection: the wall panel `panel` whose front
/// face it bounces off ([`crate::planner::Reflection::panel`]) while that panel is still mounted
/// on `wall` in front of the wall's point `(x, y, z)`, otherwise the piece covering that point
/// ([`covers_wall_reflection`]).
#[allow(clippy::too_many_arguments)]
pub fn wall_panel_treating(
    room: RoomDims,
    objects: &[RoomObject],
    panel: Option<usize>,
    wall: Wall,
    coord: f64,
    x: f64,
    y: f64,
    z: f64,
) -> Option<usize> {
    let in_front = |o: &RoomObject| {
        if o.disabled || !o.is_wall_panel() {
            return false;
        }
        let m = crate::mounting::mounting(room, o);
        let (lo, hi) = m.panel;
        let along = match wall {
            Wall::Left | Wall::Right => y >= lo[1] - 0.02 && y <= hi[1] + 0.02,
            Wall::Front | Wall::Back => x >= lo[0] - 0.02 && x <= hi[0] + 0.02,
        };
        crate::mounting::backing(room, o, m.flush).map(|(on, _)| on) == Some(wall)
            && along
            && z >= lo[2] - 0.05
            && z <= hi[2] + 0.05
    };
    panel
        .filter(|&k| objects.get(k).is_some_and(in_front))
        .or_else(|| covers_wall_reflection(room, objects, wall, coord, x, y, z))
}

/// The active wall panel `through` that takes a reflection off `wall` at `coord` without a bounce
/// off its face ([`crate::planner::Reflection::through`]), while it is still a panel mounted on
/// that stretch of wall: the one a click on the reflection's marker removes when
/// [`wall_panel_treating`] finds none.
pub fn wall_panel_through(
    room: RoomDims,
    objects: &[RoomObject],
    through: Option<usize>,
    wall: Wall,
    coord: f64,
) -> Option<usize> {
    through.filter(|&k| {
        objects.get(k).is_some_and(|o| {
            !o.disabled
                && o.is_wall_panel()
                && crate::mounting::backing_wall_coord(room, o)
                    .is_some_and(|(on, at)| on == wall && (at - coord).abs() <= WALL_FLUSH_M)
        })
    })
}

/// Return the index into `objects` of an active ceiling panel whose face covers the point
/// `(x, y)` of the ceiling, if any.
pub fn covers_ceiling_reflection(room: RoomDims, objects: &[RoomObject], x: f64, y: f64) -> Option<usize> {
    ceiling_face_over(&ceiling_panel_faces(room, objects), x, y)
}

/// The face of every active ceiling panel of `objects` as it lies in `room`, in their order:
/// the object's index and `[x0, y0, x1, y1]`, m. For callers that ask about many points
/// ([`ceiling_face_over`]).
pub(crate) fn ceiling_panel_faces(room: RoomDims, objects: &[RoomObject]) -> Vec<(usize, [f64; 4])> {
    let active = objects.iter().enumerate().filter(|(_, o)| !o.disabled && o.is_ceiling_panel());
    active
        .map(|(k, o)| {
            let c = o.clamped(room);
            (k, [c.x, c.y, c.x + c.w, c.y + c.d])
        })
        .collect()
}

/// The first of `faces` ([`ceiling_panel_faces`]) that covers the point `(x, y)` of the ceiling,
/// to within 2 cm: its object's index.
pub(crate) fn ceiling_face_over(faces: &[(usize, [f64; 4])], x: f64, y: f64) -> Option<usize> {
    faces
        .iter()
        .find(|(_, f)| x >= f[0] - 0.02 && x <= f[2] + 0.02 && y >= f[1] - 0.02 && y <= f[3] + 0.02)
        .map(|&(k, _)| k)
}

/// Smart initial placement for a new treatment object:
/// - `Soffit` fills unoccupied room corners first (maximum modal damping).
/// - `Panel5`/`Panel10`/`Panel15` target untreated side-wall first-reflection points first,
///   auto-oriented flush against the wall (`(thick, span)` on Left/Right, `(span, thick)` on Front/Back).
pub fn new_treatment_object(
    room: RoomDims,
    kind: ObjectKind,
    reflections: &[crate::planner::Reflection],
    existing: &[RoomObject],
    speakers: &[crate::planner::PlannedSpeaker],
    seats: &[Point3],
) -> RoomObject {
    let (def_w, def_d) = kind.default_size();
    // The floor each blocking object takes up, worked out once for all the candidates.
    let taken: Vec<RoomObject> =
        existing.iter().filter(|e| e.blocks_speakers()).map(|e| crate::mounting::occupied(room, e)).collect();
    let clearance = |o: &RoomObject| -> f64 {
        let mut m = seats.iter().fold(f64::INFINITY, |m, p| m.min(o.gap(p.x, p.y) - 0.25));
        for sp in speakers {
            m = m.min(o.gap(sp.pos.x, sp.pos.y) - 0.15);
        }
        let (cx, cy) = o.centre();
        for other in &taken {
            let (ox, oy) = other.centre();
            let sep_x = (cx - ox).abs() - 0.5 * (o.w + other.w);
            let sep_y = (cy - oy).abs() - 0.5 * (o.d + other.d);
            m = m.min(sep_x.max(sep_y));
        }
        m
    };

    let mut candidates: Vec<RoomObject> = Vec::new();
    if kind == ObjectKind::Soffit {
        let (w, d) = (def_w.min(room.width), def_d.min(room.length));
        for (x, y) in [
            (0.0, 0.0),
            (room.width - w, 0.0),
            (0.0, room.length - d),
            (room.width - w, room.length - d),
            (0.5 * (room.width - w), 0.0),
            (0.5 * (room.width - w), room.length - d),
            (0.0, 0.5 * (room.length - d)),
            (room.width - w, 0.5 * (room.length - d)),
        ] {
            candidates.push(RoomObject::sized(kind, x, y, w, d).clamped(room));
        }
    } else {
        let span = def_w.max(def_d);
        let thick = def_w.min(def_d);
        // 1. Prioritize first-reflection points on the walls that nothing covers yet (not one
        // under a panel that absorbs too little to treat it: no second panel goes there).
        for r in reflections.iter().filter(|r| !r.covered) {
            let (x, y, w, d) = match r.wall {
                Wall::Left => (r.x, r.y - 0.5 * span, thick, span),
                Wall::Right => (r.x - thick, r.y - 0.5 * span, thick, span),
                Wall::Front => (r.x - 0.5 * span, r.y, span, thick),
                Wall::Back => (r.x - 0.5 * span, r.y - thick, span, thick),
            };
            candidates.push(RoomObject::sized(kind, x, y, w, d).clamped(room));
        }
        // 2. Fallback: evenly distributed wall-flush slots on side, back, and front walls.
        for frac in [0.35, 0.65, 0.50, 0.20, 0.80] {
            let y_side = (frac * room.length - 0.5 * span).clamp(0.0, (room.length - span).max(0.0));
            let x_end = (frac * room.width - 0.5 * span).clamp(0.0, (room.width - span).max(0.0));
            candidates.push(RoomObject::sized(kind, 0.0, y_side, thick, span).clamped(room));
            candidates.push(RoomObject::sized(kind, (room.width - thick).max(0.0), y_side, thick, span).clamped(room));
            candidates.push(RoomObject::sized(kind, x_end, (room.length - thick).max(0.0), span, thick).clamped(room));
            candidates.push(RoomObject::sized(kind, x_end, 0.0, span, thick).clamped(room));
        }
    }

    candidates
        .iter()
        .copied()
        .find(|c| clearance(c) >= -0.01)
        .or_else(|| candidates.into_iter().max_by(|a, b| clearance(a).total_cmp(&clearance(b))))
        .unwrap_or_else(|| RoomObject::new(kind, 0.5 * room.width, 0.5 * room.length).clamped(room))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustics::{simulate, SimOptions};
    use crate::planner::{analyze, Layout, LayoutPreset, Liveliness};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn lf_alpha_is_monotonic_in_thickness_and_frequency() {
        let p5 = RoomObject::new(ObjectKind::Panel5, 1.0, 1.0);
        let p10 = RoomObject::new(ObjectKind::Panel10, 1.0, 1.0);
        let p15 = RoomObject::new(ObjectKind::Panel15, 1.0, 1.0);
        let sof = RoomObject::new(ObjectKind::Soffit, 0.21, 0.21);
        for f in [30.0, 50.0, 80.0, 125.0, 200.0] {
            let (a5, a10, a15, asof) = (lf_alpha(&p5, f), lf_alpha(&p10, f), lf_alpha(&p15, f), lf_alpha(&sof, f));
            assert!(a5 < a10 && a10 < a15 && a15 < asof, "f={f}: {a5:.3} {a10:.3} {a15:.3} {asof:.3}");
        }
        assert!(lf_alpha(&sof, 30.0) < lf_alpha(&sof, 125.0));
    }

    #[test]
    fn corner_soffits_damp_bass_modes_more_than_thin_panels_and_respect_disabled() {
        let mut base = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        base.rt60_s = Liveliness::Bare.rt60_s();
        let a_base = analyze(&base);

        // Add 4 corner soffit traps via smart placement -> should fill all 4 corners.
        let mut with_soffits = base.clone();
        for _ in 0..4 {
            let s = with_soffits.new_object(ObjectKind::Soffit);
            assert_eq!(placement_zone(with_soffits.room, &s), TreatmentZone::Corner);
            with_soffits.objects.push(s);
        }
        let a_sof = analyze(&with_soffits);

        // Add 4 thin 5 cm panels on walls.
        let mut with_p5 = base.clone();
        for _ in 0..4 {
            let p = with_p5.new_object(ObjectKind::Panel5);
            with_p5.objects.push(p);
        }
        let a_p5 = analyze(&with_p5);

        // Lowest mode T60 must drop meaningfully with 4 corner soffits (Morse & Ingard c/(16V)),
        // and far more than with 5 cm panels.
        let t_base = a_base.modes[0].t60_s;
        let t_sof = a_sof.modes[0].t60_s;
        let t_p5 = a_p5.modes[0].t60_s;
        assert!(t_sof < t_base * 0.85, "soffit T60 {t_sof:.3} vs base {t_base:.3}");
        assert!(t_sof < t_p5 - 0.15, "soffit {t_sof:.3} vs 5 cm panel {t_p5:.3}");

        // Disabling all soffits restores the baseline modes and curve exactly.
        for o in &mut with_soffits.objects {
            o.disabled = true;
        }
        let a_off = analyze(&with_soffits);
        assert!((a_off.modes[0].t60_s - t_base).abs() < 1e-9);
        assert!((a_off.scores.rough_db - a_base.scores.rough_db).abs() < 1e-9);
    }

    #[test]
    fn uniform_wall_coverage_matches_sabine_damping_and_axial_ratio() {
        use crate::room::ModalModel;
        let l = 2.4;
        let room = RoomDims::new(l, l, l);
        let mut model = ModalModel::new(room, 260.0, 100.0, crate::SPEED_OF_SOUND);
        let base_deltas: Vec<f64> = model.modes.iter().map(|m| m.delta).collect();
        // Cover all 4 vertical walls with full-width, full-height 5 cm panels (l = 2.4 m fits within
        // OBJECT_HEIGHT_RANGE_M so panels span the full wall height without artificial side seams).
        let t = 0.05;
        let mut objs = Vec::new();
        for &x in &[0.0, l - t] {
            let mut o = RoomObject::new(ObjectKind::Panel5, 0.0, 0.0);
            o.x = x;
            o.y = 0.0;
            o.w = t;
            o.d = l;
            o.h = l;
            objs.push(o);
        }
        for &y in &[0.0, l - t] {
            let mut o = RoomObject::new(ObjectKind::Panel5, 0.0, 0.0);
            o.x = 0.0;
            o.y = y;
            o.w = l;
            o.d = t;
            o.h = l;
            objs.push(o);
        }
        apply_modal_damping(&mut model, &objs);
        let s_walls: f64 = objs
            .iter()
            .map(|o| {
                let (lo, hi) = treatment_box(room, o);
                exposed_and_covered_areas(room, lo, hi).0
            })
            .sum();
        let vol = l * l * l;
        let sample_panel = &objs[0];
        let mut checked_oblique = 0;
        let mut checked_axial = 0;
        for (m, base_d) in model.modes.iter().zip(base_deltas) {
            let [nx, ny, nz_i] = m.n;
            let f_m = m.omega / (2.0 * PI);
            let alpha = lf_alpha(sample_panel, f_m);
            if alpha <= 0.05 {
                continue;
            }
            let d_add = m.delta - base_d;
            let exact_oblique = model.c * s_walls * alpha / (8.0 * vol);
            let order = nx.min(1) + ny.min(1) + nz_i.min(1);
            if order == 3 && nx <= 2 && ny <= 2 && nz_i <= 2 {
                // Oblique mode: <ψ²>/Λ = 2 on all 4 vertical walls -> Δδ = c S_walls α / (8 V).
                let ratio = d_add / exact_oblique;
                assert!(
                    (ratio - 1.0).abs() < 0.15,
                    "oblique ({nx},{ny},{nz_i}) f={f_m:.1} d_add={d_add:.3} exact={exact_oblique:.3} s_walls={s_walls:.3} alpha={alpha:.3} ratio={ratio:.3} (expected ~1.0, not 2.0)"
                );
                checked_oblique += 1;
            } else if order == 1 && nz_i == 0 && (nx == 1 || ny == 1) {
                // Horizontal axial mode (1,0,0) or (0,1,0): 2 end walls (<ψ²>/Λ = 2) + 2 side walls (= 1)
                // -> average factor = 1.5 vs 2.0 for oblique -> Δδ = 0.75 * exact_oblique.
                let ratio = d_add / (0.75 * exact_oblique);
                assert!((ratio - 1.0).abs() < 0.15, "axial ({nx},{ny},{nz_i}) ratio={ratio:.3} (expected ~1.0)");
                checked_axial += 1;
            }
        }
        assert!(checked_oblique > 0 && checked_axial > 0);
    }

    #[test]
    fn wall_panels_treat_first_reflections_and_3d_rt60_orders_by_thickness() {
        let mut base = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        base.rt60_s = Liveliness::Bare.rt60_s();
        let a0 = analyze(&base);
        let untreated_before = a0.reflections.iter().filter(|r| !r.treated).count();
        assert!(untreated_before >= 2);

        // Adding 2 10 cm panels auto-targets untreated side-wall first reflections and marks them treated.
        let mut with_panels = base.clone();
        for _ in 0..2 {
            let p = with_panels.new_object(ObjectKind::Panel10);
            with_panels.objects.push(p);
        }
        let a1 = analyze(&with_panels);
        let untreated_after = a1.reflections.iter().filter(|r| !r.treated).count();
        assert!(untreated_after < untreated_before, "before={untreated_before}, after={untreated_after}");

        // 3D Eyring 125 Hz RT60 drops monotonically: Bare > 4×5cm > 4×10cm > 4×15cm > 4×Soffit.
        let run_125 = |kind: Option<ObjectKind>| {
            let mut l = base.clone();
            if let Some(k) = kind {
                for _ in 0..4 {
                    let o = l.new_object(k);
                    l.objects.push(o);
                }
            }
            simulate(&l, &SimOptions { rays: 2000, ..SimOptions::default() }, &AtomicBool::new(false)).unwrap().eyring
                [0]
        };
        let rt_bare = run_125(None);
        let rt_5 = run_125(Some(ObjectKind::Panel5));
        let rt_10 = run_125(Some(ObjectKind::Panel10));
        let rt_15 = run_125(Some(ObjectKind::Panel15));
        let rt_sof = run_125(Some(ObjectKind::Soffit));
        assert!(
            rt_bare > rt_5 && rt_5 > rt_10 && rt_10 > rt_15 && rt_15 > rt_sof,
            "125 Hz Eyring RT60: bare={rt_bare:.3} 5cm={rt_5:.3} 10cm={rt_10:.3} 15cm={rt_15:.3} soffit={rt_sof:.3}"
        );
    }

    /// A 60 cm wide panel `h` tall flush with the left wall, its bottom edge at `bottom`.
    fn left_wall_panel(h: f64, bottom: Option<f64>) -> RoomObject {
        RoomObject { h, bottom, ..RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60) }
    }

    #[test]
    fn a_panel_without_a_set_bottom_is_centred_as_before() {
        // The rule before the bottom edge could be set: centred on 1.10 m, kept between the floor
        // and 2 cm under the ceiling.
        let old = |h: f64, max_h: f64| {
            let ceil = (max_h - 0.02).max(0.10);
            let h = h.clamp(0.10, ceil);
            let lo = (1.10 - 0.5 * h).clamp(0.0, (ceil - h).max(0.0));
            (lo, (lo + h).min(ceil))
        };
        for max_h in [1.2, 1.9, 2.4, 2.6, 3.5] {
            for h in [0.05, 0.3, 0.6, 1.2, 1.8, 2.4, 2.6] {
                for kind in [ObjectKind::Panel5, ObjectKind::Panel10, ObjectKind::Panel15] {
                    assert_eq!(z_bounds(kind, h, None, max_h), old(h, max_h), "h={h} ceiling={max_h}");
                }
                let room = RoomDims::new(4.5, 6.0, max_h);
                let (lo, hi) = treatment_box(room, &left_wall_panel(h, None));
                let o = left_wall_panel(h, None).clamped(room);
                assert_eq!((lo[2], hi[2]), old(o.height(), max_h), "h={h} ceiling={max_h}");
            }
        }
        // The default panel: 1.20 m tall, from 0.50 to 1.70 m.
        let (lo, hi) = treatment_box(RoomDims::new(4.5, 6.0, 2.6), &left_wall_panel(0.0, None));
        assert!((lo[2] - 0.50).abs() < 1e-12 && (hi[2] - 1.70).abs() < 1e-12);
        // A soffit runs from the floor up, whatever its bottom says.
        assert_eq!(z_bounds(ObjectKind::Soffit, 2.4, None, 2.6), (0.0, 2.4));
        assert_eq!(z_bounds(ObjectKind::Soffit, 1.2, Some(0.8), 2.6), (0.8, 2.0));
        let (lo, hi) = z_bounds(ObjectKind::Soffit, 2.4, Some(0.8), 2.6);
        assert!((lo - 0.18).abs() < 1e-9 && (hi - 2.58).abs() < 1e-9, "got ({lo}, {hi})");
    }

    #[test]
    fn a_set_bottom_places_the_panel_between_the_floor_and_the_ceiling() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let z = |h: f64, bottom: f64| {
            let (lo, hi) = treatment_box(room, &left_wall_panel(h, Some(bottom)));
            (lo[2], hi[2])
        };
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
        assert!(near(z(1.2, 0.0), (0.0, 1.2)));
        assert!(near(z(1.2, 0.9), (0.9, 2.1)));
        assert!(near(z(0.6, 1.5), (1.5, 2.1)));
        // Below the floor: on the floor. Too high: its top 2 cm under the ceiling.
        assert!(near(z(1.2, -0.4), (0.0, 1.2)));
        assert!(near(z(1.2, 2.0), (1.38, 2.58)));
        assert!((panel_bottom_limit(room, &left_wall_panel(1.2, None)) - 1.38).abs() < 1e-9);
        // Not a number: as if it was not set.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(near(z(1.2, bad), (0.5, 1.7)), "{bad}");
            assert_eq!(left_wall_panel(1.2, Some(bad)).clamped(room).bottom, None);
        }
        // Under a sloped ceiling the limit is the lowest ceiling over the panel.
        let attic = RoomDims::slanted(4.5, 6.0, 1.5, 2.6, SlopeWall::Right);
        let low = attic.min_ceiling_over_rect(0.0, 2.0, 0.10, 2.60);
        assert!(low < 1.6, "{low}");
        let (lo, hi) = treatment_box(attic, &left_wall_panel(0.6, Some(2.0)));
        assert!((hi[2] - (low - 0.02)).abs() < 1e-9 && (hi[2] - lo[2] - 0.6).abs() < 1e-9, "{lo:?} {hi:?}");
    }

    #[test]
    fn a_set_bottom_is_kept_and_the_box_stays_under_the_ceiling_when_the_panel_grows() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let p = left_wall_panel(0.6, Some(1.8)).clamped(room);
        assert_eq!(p.bottom, Some(1.8));
        // Taller: the panel hangs lower so its top stays under the ceiling. Keeping it in the
        // room leaves the height that was set; an edit of its height or size brings it down.
        let taller = RoomObject { h: 1.5, ..p }.clamped(room);
        assert_eq!(taller.bottom, Some(1.8));
        let (lo, hi) = treatment_box(room, &taller);
        assert!((lo[2] - 1.08).abs() < 1e-9 && (hi[2] - 2.58).abs() < 1e-9, "{lo:?} {hi:?}");
        assert!((taller.with_bottom_under_ceiling(room).bottom.unwrap() - 1.08).abs() < 1e-9);
        assert_eq!(p.with_bottom_under_ceiling(room), p);
        // Taller than the room allows: on the floor.
        assert_eq!(RoomObject { h: 2.6, ..p }.with_bottom_under_ceiling(room).bottom, Some(0.0));
        assert_eq!(treatment_box(room, &RoomObject { h: 2.6, ..p }).0[2], 0.0);
        assert_eq!(RoomObject { bottom: Some(-0.3), ..p }.clamped(room).bottom, Some(0.0));
        // Under a lower part of a sloped ceiling and back: the panel hangs where it was set.
        let attic = RoomDims::slanted(4.5, 6.0, 1.5, 2.6, SlopeWall::Left);
        let back = RoomObject { bottom: Some(1.7), ..RoomObject::sized(ObjectKind::Panel10, 0.2, 5.9, 0.6, 0.1) };
        let back = RoomObject { h: 0.6, ..back }.clamped(attic);
        assert!((treatment_box(attic, &back).0[2] - 1.7).abs() < 1e-9);
        let low = RoomObject { x: 3.5, ..back }.clamped(attic);
        assert!(treatment_box(attic, &low).0[2] < 1.0, "{:?}", treatment_box(attic, &low));
        let again = RoomObject { x: 0.2, ..low }.clamped(attic);
        assert_eq!(again, back);
        assert!((treatment_box(attic, &again).0[2] - 1.7).abs() < 1e-9);
        // Not set stays not set, and other kinds keep what they had (it is ignored).
        assert_eq!(left_wall_panel(1.5, None).clamped(room).bottom, None);
        let bed = RoomObject { bottom: Some(5.0), ..RoomObject::new(ObjectKind::Bed, 2.0, 3.0) };
        assert_eq!(bed.clamped(room).bottom, Some(5.0));
    }

    #[test]
    fn the_bottom_edge_is_only_saved_when_set() {
        let plain = left_wall_panel(1.2, None);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("bottom"), "{json}");
        let raised = left_wall_panel(1.2, Some(0.9));
        let json_raised = serde_json::to_string(&raised).unwrap();
        assert!(json_raised.contains("\"bottom\":0.9"), "{json_raised}");
        assert_eq!(serde_json::from_str::<RoomObject>(&json_raised).unwrap(), raised);
        // An object saved before the field existed loads with it unset, and gives the same box.
        let old = r#"{"kind":"Panel10","x":0.0,"y":2.0,"w":0.1,"d":0.6,"h":1.2}"#;
        let loaded: RoomObject = serde_json::from_str(old).unwrap();
        assert_eq!(loaded, plain);
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let (lo, hi) = treatment_box(room, &loaded);
        assert!((lo[2] - 0.5).abs() < 1e-12 && (hi[2] - 1.7).abs() < 1e-12, "{lo:?} {hi:?}");
        // A whole layout that never sets it is saved without the key.
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let p = lay.new_object(ObjectKind::Panel10);
        lay.objects.push(p);
        assert!(!serde_json::to_string(&lay).unwrap().contains("bottom"));
    }

    #[test]
    fn a_panel_raised_above_the_bounce_no_longer_treats_it() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        // A bounce on the left wall at 1.1 m, behind the default panel (0.50 to 1.70 m).
        let covers = |o: RoomObject| covers_wall_reflection(room, &[o], Wall::Left, 0.0, 0.0, 2.3, 1.1).is_some();
        assert!(covers(left_wall_panel(1.2, None)));
        assert!(covers(left_wall_panel(1.2, Some(0.2))));
        assert!(!covers(left_wall_panel(1.2, Some(1.3))));
        assert!(!covers(left_wall_panel(0.6, Some(0.0))));

        // The planner's reflection list follows: raise the panels and the bounces are untreated.
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.rt60_s = Liveliness::Bare.rt60_s();
        let untreated = |l: &Layout| analyze(l).reflections.iter().filter(|r| !r.treated).count();
        let before = untreated(&lay);
        for _ in 0..2 {
            let p = lay.new_object(ObjectKind::Panel10);
            lay.objects.push(p);
        }
        let with_panels = untreated(&lay);
        assert!(with_panels < before, "before={before}, with panels={with_panels}");
        for o in &mut lay.objects {
            o.h = 0.4;
            o.bottom = Some(2.0);
        }
        assert_eq!(untreated(&lay), before);
    }
}
