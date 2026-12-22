//! L-shape Wing/Extension input math, diagram/canvas labels, and inner-wall distance notes.
//!
//! Internally SweepSpot represents every L-shaped room subtractively as an outer bounding box
//! minus one corner cutout (`Footprint::LShape`). This module adds a purely presentational
//! additive ("Main room + Wing") view and clearer dimensions without changing `RoomDims` or
//! the acoustic solvers.

use super::*;

/// Vertical flip between a cutout corner and the corner where the L-shape wing sticks out:
/// a Front-left cutout means the wing sticks out at Back-left, and vice versa.
pub(super) const fn flip_front_back(c: CutoutCorner) -> CutoutCorner {
    match c {
        CutoutCorner::FrontLeft => CutoutCorner::BackLeft,
        CutoutCorner::FrontRight => CutoutCorner::BackRight,
        CutoutCorner::BackLeft => CutoutCorner::FrontLeft,
        CutoutCorner::BackRight => CutoutCorner::FrontRight,
    }
}

/// Decompose an L-shaped room's main box into `(wing_corner, main_w, main_l, ext_w, ext_l)` in m.
/// Returns `None` for rectangular or U-shaped rooms.
pub(super) fn l_wing_dims(r: RoomDims) -> Option<(CutoutCorner, f64, f64, f64, f64)> {
    let Footprint::LShape { corner, cut_width, cut_length } = r.footprint else {
        return None;
    };
    let (_, _, mw, ml) = main_frame(r);
    Some((flip_front_back(corner), mw - cut_width, ml, cut_width, ml - cut_length))
}

/// Horizontal width of any cutout touching the left outer edge of the main room.
fn left_cut_width(r: RoomDims) -> f64 {
    match r.footprint {
        Footprint::LShape { corner: CutoutCorner::FrontLeft | CutoutCorner::BackLeft, cut_width, .. } => cut_width,
        _ => 0.0,
    }
}

/// Convert an additive L-shape edit `(wing_orient, main_w, main_l, ext_w, ext_l)` into the
/// equivalent subtractive `RoomDims` plus the horizontal shift (`dx`) that keeps room contents
/// anchored to the main listening rectangle when a left-side wing changes width or side.
pub(super) fn apply_l_ext_edit(
    current: RoomDims,
    wing_orient: i32,
    main_w_text: &str,
    main_l_text: &str,
    ext_w_text: &str,
    ext_l_text: &str,
) -> Option<(RoomDims, f64)> {
    let (_, cur_mw, cur_ml, cur_ew, cur_el) = l_wing_dims(current)?;
    let (_, _, box_w, box_l) = main_frame(current);
    let (bay_w, bay_l) = (current.width - box_w, current.length - box_l);
    let max_box_w = 15.0 - bay_w;
    let max_box_l = 15.0 - bay_l;

    let wing_corner = CutoutCorner::from_index(wing_orient.clamp(0, 3) as usize);
    let cutout_corner = flip_front_back(wing_corner);

    let main_w = parse_len(main_w_text, cur_mw, MIN_WING_M, (max_box_w - MIN_CUTOUT_M).max(MIN_WING_M))?;
    let main_l = parse_len(main_l_text, cur_ml, 1.5, max_box_l)?;
    let max_ext_w = (max_box_w - main_w).max(MIN_CUTOUT_M);
    let ext_w = parse_len(ext_w_text, cur_ew, MIN_CUTOUT_M, max_ext_w)?;
    if main_w + ext_w < 1.5 - 1e-9 || main_w + ext_w > max_box_w + 1e-9 {
        return None;
    }

    let max_ext_l = (main_l - MIN_CUTOUT_M).max(MIN_WING_M);
    let ext_l_unchanged = parse_len(ext_l_text, cur_el, MIN_WING_M, (cur_ml - MIN_CUTOUT_M).max(MIN_WING_M))
        .is_some_and(|v| (v - cur_el).abs() < 1e-9);
    let ext_l = if ext_l_unchanged && main_l < cur_ml - 1e-9 && cur_el > max_ext_l {
        max_ext_l
    } else {
        parse_len(ext_l_text, cur_el, MIN_WING_M, max_ext_l)?
    };

    let cut_width = ext_w;
    let cut_length = main_l - ext_l;
    let mut next = current;
    next.width = main_w + ext_w + bay_w;
    next.length = main_l + bay_l;
    next.extra_notches = [None; 4];
    next = next.with_footprint(Footprint::LShape { corner: cutout_corner, cut_width, cut_length }).normalized();
    if !next.is_valid() {
        return None;
    }
    let shift_dx = left_cut_width(next) - left_cut_width(current);
    Some((next, shift_dx))
}

/// Label drawn inside an L-shape cutout or U-shape notch void on the main canvas.
pub(super) fn cutout_rect_label(r: RoomDims, cut: [f64; 4]) -> String {
    let w = (cut[2] - cut[0]).max(0.0);
    let l = (cut[3] - cut[1]).max(0.0);
    let kind = if matches!(r.footprint, Footprint::LShape { .. }) { "Cutout" } else { "Notch" };
    format!("{kind} {} × {}", units::len(w), units::len(l))
}

/// Visible helper line under the floor-shape diagram summarizing both outer span and wing side.
pub(super) fn shape_hint_for(r: RoomDims, l_ext_mode: bool) -> String {
    let (_, _, box_w, box_l) = main_frame(r);
    match r.footprint {
        Footprint::Rectangle if !r.has_any_notch() => String::new(),
        Footprint::LShape { corner, cut_width, cut_length } => {
            let wing = flip_front_back(corner);
            let outer_w = units::len(box_w);
            let outer_l = units::len(box_l);
            if l_ext_mode {
                let main_w = units::len(box_w - cut_width);
                let ext_w = units::len(cut_width);
                let ext_l = units::len(box_l - cut_length);
                format!(
                    "Main {main_w} × {outer_l} + {ext_w} × {ext_l} wing at {} · outer span {outer_w} × {outer_l}. Need a wall between them? Add → Walls & openings → Wall.",
                    wing.name()
                )
            } else {
                format!(
                    "Outer span {outer_w} × {outer_l} · {} cutout (wing at {}) · click a corner or drag the amber handle.",
                    corner.name(),
                    wing.name()
                )
            }
        }
        _ => {
            let notch_names: Vec<&str> =
                SlopeWall::ALL.into_iter().filter(|&w| r.notch_on(w).is_some()).map(|w| w.name()).collect();
            let walls = notch_names.join(" + ");
            format!("{walls} notch(es) · toggle any wall, type Offset, or drag the notch handles on the plan.")
        }
    }
}

/// Push additive Wing/Extension texts and labeled dimensions for the L-shape panel and diagram.
pub(super) fn push_l_shape_props(p: &Planner<'_>, r: RoomDims, l_ext_mode: bool) {
    p.set_l_ext_mode(l_ext_mode);
    if let Some((wing, main_w, main_l, ext_w, ext_l)) = l_wing_dims(r) {
        let (_, _, box_w, box_l) = main_frame(r);
        p.set_l_wing_orient(wing.index() as i32);
        p.set_l_main_w_text(units::field(main_w).into());
        p.set_l_ext_w_text(units::field(ext_w).into());
        p.set_l_ext_l_text(units::field(ext_l).into());
        p.set_l_outer_w_text(units::len(box_w).into());
        p.set_l_outer_l_text(units::len(box_l).into());
        p.set_l_rem_w_text(units::len(main_w).into());
        p.set_l_rem_l_text(units::len(ext_l).into());
        if l_ext_mode {
            p.set_l_cut_w_dim(units::len(ext_w).into());
            p.set_l_cut_l_dim(units::len(ext_l).into());
        } else {
            p.set_l_cut_w_dim(units::len(ext_w).into());
            p.set_l_cut_l_dim(units::len(main_l - ext_l).into());
        }
    } else {
        p.set_l_wing_orient(flip_front_back(CutoutCorner::BackRight).index() as i32);
        p.set_l_main_w_text(SharedString::default());
        p.set_l_ext_w_text(SharedString::default());
        p.set_l_ext_l_text(SharedString::default());
        p.set_l_outer_w_text(SharedString::default());
        p.set_l_outer_l_text(SharedString::default());
        p.set_l_rem_w_text(SharedString::default());
        p.set_l_rem_l_text(SharedString::default());
        p.set_l_cut_w_dim(SharedString::default());
        p.set_l_cut_l_dim(SharedString::default());
    }
}

/// If `(px, py)` sits directly beside an inner cutout wall (closer than the opposite outer wall
/// on that axis), describe that true wall distance so users aren't misled by the bounding-box
/// `FROM LEFT` / `FROM FRONT` coordinates.
pub(super) fn inner_wall_note(room: RoomDims, px: f64, py: f64) -> Option<String> {
    if room.is_rectangular() {
        return None;
    }
    let [mx0, my0, mx1, my1] = room.main_box();
    let eps = 1e-6;
    let mut best_x: Option<(f64, &str, f64)> = None;
    let mut best_y: Option<(f64, &str, f64)> = None;

    for seg in room.wall_segments() {
        if !seg.is_inner || seg.bay || !seg.is_axis() {
            continue;
        }
        let (s_lo, s_hi) = seg.span();
        match seg.side {
            SlopeWall::Left
                if seg.coord() > mx0 + eps && py >= s_lo - eps && py <= s_hi + eps && px >= seg.coord() - eps =>
            {
                let d = px - seg.coord();
                if d < (mx1 - px) - eps && best_x.is_none_or(|(bd, ..)| d < bd) {
                    best_x = Some((d, "left", seg.coord() - mx0));
                }
            }
            SlopeWall::Right
                if seg.coord() < mx1 - eps && py >= s_lo - eps && py <= s_hi + eps && px <= seg.coord() + eps =>
            {
                let d = seg.coord() - px;
                if d < (px - mx0) - eps && best_x.is_none_or(|(bd, ..)| d < bd) {
                    best_x = Some((d, "right", mx1 - seg.coord()));
                }
            }
            SlopeWall::Front
                if seg.coord() > my0 + eps && px >= s_lo - eps && px <= s_hi + eps && py >= seg.coord() - eps =>
            {
                let d = py - seg.coord();
                if d < (my1 - py) - eps && best_y.is_none_or(|(bd, ..)| d < bd) {
                    best_y = Some((d, "front", seg.coord() - my0));
                }
            }
            SlopeWall::Back
                if seg.coord() < my1 - eps && px >= s_lo - eps && px <= s_hi + eps && py <= seg.coord() + eps =>
            {
                let d = seg.coord() - py;
                if d < (py - my0) - eps && best_y.is_none_or(|(bd, ..)| d < bd) {
                    best_y = Some((d, "back", my1 - seg.coord()));
                }
            }
            _ => {}
        }
    }

    let mut parts = Vec::new();
    for entry in [best_x, best_y].into_iter().flatten() {
        let (d, side, cutout_off) = entry;
        parts.push(format!(
            "{} from inner {side} wall (cutout extends {} from {side} edge)",
            units::len(d),
            units::len(cutout_off)
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Wire the Wing/Extension mode toggle and dimension callbacks cleanly outside the larger
/// `connect_shape_and_cutout_callbacks` function.
pub(super) fn connect_l_ext_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    {
        let weak = Rc::downgrade(ctrl);
        p.on_l_ext_mode_changed(move |ext_mode| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                if c.l_ext_mode == ext_mode {
                    return;
                }
                c.l_ext_mode = ext_mode;
                let mut patch = UiPatch::empty();
                patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_l_ext_changed(move |wing_orient, main_w, main_l, ext_w, ext_l| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed =
                apply_l_ext_edit(cur, wing_orient, main_w.as_str(), main_l.as_str(), ext_w.as_str(), ext_l.as_str());
            commit_room_with_shift(&ctrl, parsed);
        });
    }
}
