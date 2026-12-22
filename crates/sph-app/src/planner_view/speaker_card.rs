//! Speaker selection card builder, orientation summary, and redesigned dimension/axis/mounting
//! fields (#34). Extracted from `cards.rs` to keep both modules concise and under the SLOC limit.

use super::cards::{bay_pane_at, SelectionCard};
use super::shape_ext::inner_wall_note;
use super::toe_controls::{cabinet_back_gap, format_sub_facing_label, format_tilt_label, format_toe_label};
use super::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SpeakerSpecsCard {
    pub(super) height_text: String,
    pub(super) width_text: String,
    pub(super) depth_text: String,
    pub(super) axis_x_text: String,
    pub(super) axis_y_text: String,
    pub(super) woofer_offset_text: String,
    pub(super) bottom_text: String,
}

struct SpeakerOrientCard {
    toe_auto: bool,
    toe_deg: f32,
    toe_text: String,
    toe_label: String,
    tilt_auto: bool,
    tilt_deg: f32,
    tilt_min: f32,
    tilt_max: f32,
    tilt_text: String,
    tilt_label: String,
    sub_facing_auto: bool,
    sub_facing_label: String,
}

fn speaker_orient_card(
    layout: &Layout,
    sp_idx: usize,
    sp: &PlannedSpeaker,
    lines: &mut Vec<String>,
) -> SpeakerOrientCard {
    if sp.role.is_sub() {
        let wall = layout.sub_facing_wall(sp_idx);
        let auto = sp.sub_facing.is_none();
        let label = format_sub_facing_label(wall, auto);
        lines.push(format!("Facing: {label}"));
        if let Some((face_wall, driver_gap)) = layout.sub_driver_wall_gap(sp_idx) {
            let free_gap = sph_core::planner::sub_driver_free_gap_m(sp.depth());
            if driver_gap < free_gap {
                lines.push(format!(
                    "Driver baffle ≈ {} from the {} wall (tight — leave ≥ {} or rotate)",
                    units::len(driver_gap),
                    wall_name(face_wall),
                    units::len(free_gap),
                ));
            } else {
                lines.push(format!(
                    "Driver baffle ≈ {} from the {} wall",
                    units::len(driver_gap),
                    wall_name(face_wall)
                ));
            }
        }
        return SpeakerOrientCard {
            toe_auto: true,
            toe_deg: 0.0,
            toe_text: String::new(),
            toe_label: String::new(),
            tilt_auto: true,
            tilt_deg: 0.0,
            tilt_min: sph_core::planner::BOOKSHELF_TILT_MIN_DEG as f32,
            tilt_max: sph_core::planner::BOOKSHELF_TILT_MAX_DEG as f32,
            tilt_text: String::new(),
            tilt_label: String::new(),
            sub_facing_auto: auto,
            sub_facing_label: label,
        };
    }
    let toe_auto = sp.clamped_toe_deg().is_none();
    let toe_eff = layout.speaker_toe_deg(sp_idx);
    let toe_slider = toe_eff.clamp(TOE_MIN_DEG, TOE_MAX_DEG).round();
    let toe_label = format_toe_label(toe_eff, toe_auto);
    lines.push(format!("Toe: {toe_label}"));
    let toe_text = if toe_slider.abs() < 0.5 { "0".to_string() } else { format!("{toe_slider:.0}") };

    let (tilt_lo, tilt_hi) = sp.tilt_range();
    let tilt_auto = sp.clamped_tilt_deg().is_none();
    let tilt_eff = layout.speaker_tilt_deg(sp_idx);
    let tilt_slider = tilt_eff.clamp(tilt_lo, tilt_hi).round();
    let tilt_label = format_tilt_label(tilt_eff, tilt_auto);
    lines.push(format!("Tilt: {tilt_label}"));
    let tilt_text = if tilt_slider.abs() < 0.5 { "0".to_string() } else { format!("{tilt_slider:.0}") };

    SpeakerOrientCard {
        toe_auto,
        toe_deg: toe_slider as f32,
        toe_text,
        toe_label,
        tilt_auto,
        tilt_deg: tilt_slider as f32,
        tilt_min: tilt_lo as f32,
        tilt_max: tilt_hi as f32,
        tilt_text,
        tilt_label,
        sub_facing_auto: true,
        sub_facing_label: String::new(),
    }
}

pub(super) fn speaker_specs(sp: &PlannedSpeaker) -> SpeakerSpecsCard {
    let ax = sp.axis_x();
    SpeakerSpecsCard {
        height_text: units::field(sp.cabinet_height()),
        width_text: units::field(sp.width()),
        depth_text: units::field(sp.depth()),
        axis_x_text: if ax.abs() < 1e-4 { "0".to_string() } else { units::field(ax) },
        axis_y_text: units::field(sp.below_driver()),
        woofer_offset_text: if sp.is_tower() { units::field(sp.woofer_offset_from_bottom()) } else { String::new() },
        bottom_text: units::field(sp.cabinet_bottom_z()),
    }
}

pub(super) fn build_speaker_card(
    layout: &Layout,
    analysis: &Analysis,
    sp_idx: usize,
    mirror_lock: bool,
    lock_x: bool,
    lock_y: bool,
) -> SelectionCard {
    let room = layout.room;
    let Some(sp) = layout.speakers.get(sp_idx) else {
        return SelectionCard::default();
    };
    let title = layout.speaker_display_name(sp_idx);
    let (mx, my, mw, _) = main_frame(room);
    let (spx, spy) = (sp.pos.x - mx, sp.pos.y - my);
    let (side_d, side_name) = if spx <= mw - spx { (spx, "left") } else { (mw - spx, "right") };
    let dist_seat = sp.pos.dist(&layout.seat);
    let mut lines = vec![
        format!("{} from the front wall · {} from the {side_name} wall", units::len(spy), units::len(side_d)),
        format!("{} to your ears", units::len(dist_seat)),
    ];
    if let Some(note) = inner_wall_note(room, sp.pos.x, sp.pos.y) {
        lines.push(note);
    }
    let orient = speaker_orient_card(layout, sp_idx, sp, &mut lines);
    let mount = mount_controls::speaker_mount_card(layout, sp_idx, sp, &mut lines);
    if let Some((gap, wall)) = cabinet_back_gap(layout, sp_idx) {
        lines.push(format!("Back of the cabinet ≈ {} from the {wall}", units::len(gap.max(0.0))));
    }
    if !room.is_flat() {
        lines.push(format!("Ceiling above: {}", units::len(room.ceiling_height_at(sp.pos.x, sp.pos.y))));
    }
    if let Some(b) = analysis.boundaries.iter().find(|b| b.speaker == sp_idx) {
        let (gx, gy) = room.ceiling_gradient_at(sp.pos.x, sp.pos.y);
        let floor = if gx * gx + gy * gy < 1e-4 && sp.bass_z() > room.ceiling_clearance(sp.bass_pos()) {
            "ceiling"
        } else {
            "floor"
        };
        let walls = if room.has_any_bay() { room.wall_segments() } else { Vec::new() };
        let surface = |(wall, dist): (Wall, f64), dirs: [(f64, f64); 2]| {
            if bay_pane_at(&walls, sp.pos, dirs, dist) {
                "bay window".to_string()
            } else {
                format!("{} wall", wall_name(wall))
            }
        };
        lines.push(format!(
            "Boundary dip {:.0} dB at {:.0} Hz ({} {}, {} {}, {floor} {}) · floor bounce ≈ {:.0} Hz",
            b.dip_db,
            b.dip_hz,
            surface(b.end, [(0.0, -1.0), (0.0, 1.0)]),
            units::len(b.end.1),
            surface(b.side, [(-1.0, 0.0), (1.0, 0.0)]),
            units::len(b.side.1),
            units::len(b.floor_m),
            b.floor_hz
        ));
    }
    let reference = if sp.role.is_sub() {
        "Distances are to the centre of the subwoofer. It is modelled as a cube (Cube size = width, depth, and height); \
         Driver height is the driver's centre (= Lift + ½ Cube size). Set Width/Height under Cabinet to model a non-cube sub."
            .to_string()
    } else if sp.is_tower() {
        "Distances are to the middle of the front panel (the baffle, offset by Axis X/Y below); height is the tweeter's. \
         The bass comes from the woofers lower down."
            .to_string()
    } else {
        "Distances are to the middle of the front panel (the baffle, offset by Axis X/Y below); height is the tweeter's."
            .to_string()
    };
    let mirrored_locked = mirror_lock && layout.mirror_of(sp_idx).is_some();
    let maxis = layout.mirror_axis();
    let lr_facing = maxis.0.abs() > maxis.1.abs();
    let (labels, tips) = if sp.role.is_sub() { super::cards::sub_field_labels() } else { field_labels(true, false) };
    SelectionCard {
        title,
        detail: lines.join("\n"),
        removable: true,
        reference,
        pinned: sp.pinned,
        x: units::field(spx),
        y: units::field(spy),
        z: units::field(sp.pos.z),
        depth: units::field(sp.depth()),
        head_dist: units::field(dist_seat),
        kind_editable: !sp.role.is_sub(),
        tower: sp.is_tower(),
        woofer: if sp.is_tower() { units::field(sp.bass_z()) } else { String::new() },
        toe_auto: orient.toe_auto,
        toe_deg: orient.toe_deg,
        toe_text: orient.toe_text,
        toe_label: orient.toe_label,
        tilt_auto: orient.tilt_auto,
        tilt_deg: orient.tilt_deg,
        tilt_min: orient.tilt_min,
        tilt_max: orient.tilt_max,
        tilt_text: orient.tilt_text,
        tilt_label: orient.tilt_label,
        sub_facing_auto: orient.sub_facing_auto,
        sub_facing_label: orient.sub_facing_label,
        is_speaker: true,
        mount,
        specs: speaker_specs(sp),
        labels,
        tips,
        pinnable: true,
        height: String::new(),
        disableable: sp.role.is_sub(),
        disabled: sp.disabled,
        rotatable: sp.role.is_sub(),
        lock_x,
        lock_y,
        can_center_x: !mirrored_locked || lr_facing,
        can_center_y: !mirrored_locked || !lr_facing,
    }
}
