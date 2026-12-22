//! Selection card construction, wall/bay reflection lookup, and field labels.

use super::*;

/// What the floating card of the selected item shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SelectionCard {
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) removable: bool,
    /// What every distance of this item is measured to.
    pub(super) reference: String,
    pub(super) pinned: bool,
    /// Edit-field texts in the current units: from the left wall, from the front wall, height,
    /// cabinet depth ("" = no depth field), and distance to the listener's head (speakers only).
    pub(super) x: String,
    pub(super) y: String,
    pub(super) z: String,
    pub(super) depth: String,
    pub(super) head_dist: String,
    /// A main speaker: it can be a stand-mount or a tower.
    pub(super) kind_editable: bool,
    pub(super) tower: bool,
    /// Tower woofer height in the current units ("" unless a tower).
    pub(super) woofer: String,
    /// Main speaker toe-in/toe-out readout and state.
    pub(super) toe_auto: bool,
    pub(super) toe_deg: f32,
    pub(super) toe_text: String,
    pub(super) toe_label: String,
    /// Main speaker vertical tilt readout and state (range depends on bookshelf vs tower).
    pub(super) tilt_auto: bool,
    pub(super) tilt_deg: f32,
    pub(super) tilt_min: f32,
    pub(super) tilt_max: f32,
    pub(super) tilt_text: String,
    pub(super) tilt_label: String,
    /// Subwoofer wall-aligned facing readout and state.
    pub(super) sub_facing_auto: bool,
    pub(super) sub_facing_label: String,
    /// Speaker stand mount & base elevation ("lift") readout and state.
    pub(super) is_speaker: bool,
    pub(super) mount: mount_controls::SpeakerMountCard,
    /// Speaker external dimensions, baffle acoustic axis, and cabinet bottom fields (#34).
    pub(super) specs: super::speaker_card::SpeakerSpecsCard,
    /// Labels and hover tips of the four fields.
    pub(super) labels: [String; 4],
    pub(super) tips: [String; 4],
    /// Seat, speakers and acoustic panels: Auto-place can be told to leave it.
    pub(super) pinnable: bool,
    /// Furniture: its height in the current units ("" for the rest).
    pub(super) height: String,
    /// Furniture/objects: can be disabled or rotated 90°.
    pub(super) disableable: bool,
    pub(super) disabled: bool,
    pub(super) rotatable: bool,
    /// Per-item axis drag locks.
    pub(super) lock_x: bool,
    pub(super) lock_y: bool,
    /// Whether horizontal / vertical room-center snap buttons apply.
    pub(super) can_center_x: bool,
    pub(super) can_center_y: bool,
}

pub(super) fn field_labels(depth: bool, seat: bool) -> ([String; 4], [String; 4]) {
    (
        [
            "FROM LEFT".into(),
            "FROM FRONT".into(),
            if seat { "EAR HEIGHT" } else { "HEIGHT" }.into(),
            if depth { "DEPTH" } else { "" }.into(),
        ],
        [
            "Distance from the left wall to the dot (Enter to apply)".into(),
            "Distance from the front wall to the dot (Enter to apply)".into(),
            if seat {
                "Height of your ears above the floor when seated"
            } else {
                "Height of the drivers above the floor (tweeter for a speaker)"
            }
            .into(),
            "Cabinet depth (a subwoofer: its width and depth). The plan draws the cabinet this size and keeps it inside \
             the room"
                .into(),
        ],
    )
}

pub(super) fn sub_field_labels() -> ([String; 4], [String; 4]) {
    (
        ["FROM LEFT".into(), "FROM FRONT".into(), "DRIVER HEIGHT".into(), "CUBE SIZE".into()],
        [
            "Distance from the left wall to the centre of the subwoofer (Enter to apply)".into(),
            "Distance from the front wall to the centre of the subwoofer (Enter to apply)".into(),
            "Height of the driver's centre above the floor (= Elevation / Lift + half the cube size). Editing this also updates Lift (Enter to apply)".into(),
            "Width, depth, and height of the subwoofer cabinet (modeled as a cube). Changing it keeps Lift the same and adjusts Driver height".into(),
        ],
    )
}

/// Whether the wall `seg` is an inner wall of an L or U room: not one of the main room's four
/// outer walls and not a bay's pane. ([`WallSegment::is_inner`] is also set for the main room's
/// wall on a bay's side, which is not on the bounding box's edge.)
pub(super) fn is_inner_wall(room: RoomDims, seg: &WallSegment) -> bool {
    let [x0, y0, x1, y1] = room.main_box();
    let edge = match seg.side {
        SlopeWall::Left => x0,
        SlopeWall::Right => x1,
        SlopeWall::Front => y0,
        SlopeWall::Back => y1,
    };
    seg.is_inner && !seg.bay && (seg.coord() - edge).abs() > 1e-6
}

/// The wall segment a first reflection off `wall` at `(x, y)` is on.
pub(super) fn reflection_segment(walls: &[WallSegment], wall: Wall, x: f64, y: f64) -> Option<WallSegment> {
    let side = match wall {
        Wall::Left => SlopeWall::Left,
        Wall::Right => SlopeWall::Right,
        Wall::Front => SlopeWall::Front,
        Wall::Back => SlopeWall::Back,
    };
    walls
        .iter()
        .filter(|s| s.side == side && s.contains_xy(x, y, 0.03))
        .min_by(|a, b| a.dist_xy(x, y).total_cmp(&b.dist_xy(x, y)))
        .copied()
}

/// Whether the surface `dist` m from `pos` along one of `dirs` is a bay's pane. (The walls that
/// load a woofer, [`Boundary::side`] and [`Boundary::end`], are the first ones met along the
/// room's axes.)
pub(super) fn bay_pane_at(walls: &[WallSegment], pos: Point3, dirs: [(f64, f64); 2], dist: f64) -> bool {
    dirs.into_iter().any(|(ux, uy)| {
        ray_hit_walls_2d(walls, pos.x, pos.y, ux, uy).is_some_and(|(t, seg)| seg.bay && (t - dist).abs() < 1e-6)
    })
}

use super::speaker_card::build_speaker_card;

#[cfg(test)]
pub(super) fn build_selection_card(layout: &Layout, analysis: &Analysis, selected: Option<usize>) -> SelectionCard {
    build_selection_card_with_locks(layout, analysis, selected, true, &HashMap::new())
}

pub(super) fn build_selection_card_with_locks(
    layout: &Layout,
    analysis: &Analysis,
    selected: Option<usize>,
    mirror_lock: bool,
    axis_locks: &HashMap<usize, (bool, bool)>,
) -> SelectionCard {
    let Some(idx) = selected else {
        return SelectionCard::default();
    };
    let (lock_x, lock_y) = item_locks(axis_locks, idx);
    if idx == 0 {
        return build_seat_card(layout, lock_x, lock_y);
    }
    if let Some(k) = object_index(layout, idx) {
        return build_object_card(layout, k, lock_x, lock_y);
    }
    build_speaker_card(layout, analysis, idx - 1, mirror_lock, lock_x, lock_y)
}

fn build_seat_card(layout: &Layout, lock_x: bool, lock_y: bool) -> SelectionCard {
    let room = layout.room;
    let s = layout.seat;
    // Measured from the main room's walls (a bay is not part of them).
    let (mx, my, mw, ml) = main_frame(room);
    let (sx, sy) = (s.x - mx, s.y - my);
    let (side_d, side_name) = if sx <= mw - sx { (sx, "left") } else { (mw - sx, "right") };
    let back_d = (ml - sy).max(0.0);
    let pct = (sy / ml.max(1e-6) * 100.0).round();
    let seats = match (layout.seat_style, layout.area) {
        (SeatStyle::Head, 0) => "Single head position".to_string(),
        (SeatStyle::Head, n) => format!(
            "{} head positions, {} apart",
            if n == 1 { 3 } else { 5 },
            units::short(sph_core::planner::SEAT_PITCH_M)
        ),
        (SeatStyle::Seat, 0) => "One seat".to_string(),
        (SeatStyle::Seat, n) => format!(
            "{}-seat sofa, seats {} apart",
            if n == 1 { 3 } else { 5 },
            units::short(sph_core::planner::SEAT_PITCH_M)
        ),
    };
    let ceiling_line = if room.is_flat() {
        String::new()
    } else {
        format!("\nCeiling above ears: {}", units::len(room.ceiling_height_at(s.x, s.y)))
    };
    let mut detail = format!(
            "{} from the front wall · {} from the {side_name} wall\n{} from the back wall ({pct:.0}% of room length)\n{seats} · faces the {}{ceiling_line}",
            units::len(sy),
            units::len(side_d),
            units::len(back_d),
            layout.anchor().name()
        );
    if let Some(note) = inner_wall_note(room, s.x, s.y) {
        detail.push('\n');
        detail.push_str(&note);
    }
    let (default_title, reference) = if layout.seat_style.is_head() {
        (
            "Head position",
            "Distances are to your ears (centre of the head marker, where the microphone goes). Can sit at or over a desk whose top is below ear height.",
        )
    } else {
        (
            "Listening seat",
            "Distances are to your ears: the middle seat's head position, where the microphone goes (not the chair back).",
        )
    };
    let title = layout.seat_custom_name().map(str::to_string).unwrap_or_else(|| default_title.to_string());
    SelectionCard {
        title,
        detail,
        removable: false,
        reference: reference.to_string(),
        pinned: layout.seat_pinned,
        x: units::field(sx),
        y: units::field(sy),
        z: units::field(s.z),
        labels: field_labels(false, true).0,
        tips: field_labels(false, true).1,
        pinnable: true,
        lock_x,
        lock_y,
        can_center_x: true,
        can_center_y: true,
        ..SelectionCard::default()
    }
}

fn object_what_text(layout: &Layout, o: &RoomObject, mounted: Option<&sph_core::mounting::Mounting>) -> String {
    if o.disabled {
        return "Disabled: ignored by Auto-place, heatmaps, modal bass and 3D acoustics. Toggle back on anytime to compare."
            .to_string();
    }
    if let Some(m) = mounted {
        return bass_panel::treatment_note(layout, o, m.gap);
    }
    match o.kind {
        ObjectKind::Rug if layout.floor_covering.treats_floor_reflection() => {
            "Speakers and the seat can stand on it. The carpet under it already softens the floor reflections (the \
             round dots) in the mids and treble as a rug does, so the rug adds next to nothing there; the bass \
             doesn't change."
        }
        ObjectKind::Rug => {
            "Speakers and the seat can stand on it. Where it lies under a floor reflection (the round dots) it softens \
             the mids and treble; the bass doesn't change. For a wall-to-wall carpeted room, set Room → Floor instead."
        }
        ObjectKind::Sofa => "The seat can be on it; Auto-place keeps the speakers off it.",
        ObjectKind::Door if sph_core::openings::standing_wall(layout.room, o).is_none() => {
            "Not against a wall, so it is not a doorway: for that its whole width must be flush with one \
             stretch of wall. Auto-place keeps the speakers and the seat off it. Double-click to open or close."
        }
        ObjectKind::Door => "Auto-place keeps the speakers and the seat off it. Double-click to open or close.",
        ObjectKind::Opening => match sph_core::openings::wall_opening_wall(layout.room, o) {
            Some(_) => {
                "Open pass-through to another room (no door installed): rays escape through the opening with \
                 no swing zone or door leaf. Speakers and the seat can stand near it."
            }
            None => "Not against a wall, so it has no effect. Drag it flush to a wall (Rotate 90° for a side wall).",
        },
        ObjectKind::Window => match sph_core::openings::window_wall(layout.room, o) {
            Some(_) => {
                "Glass flexes and soaks up some bass (single glazing more than double); closed drapes soak up the \
                 mids and treble. Speakers and the seat can stand in front of it. Double-click to open or close drapes."
            }
            None => "Not against a wall, so it has no effect. Drag it flush to a wall (Rotate 90° for a side wall).",
        },
        ObjectKind::Desk | ObjectKind::DiningTable => {
            if layout.seat_style.is_head() && layout.seat.z > o.height() {
                "Head position can sit over it (ears are above the top); lifted or desktop speakers can sit on top, while floor-standing speakers stay off it."
            } else if layout.seat_style.is_head() {
                "Auto-place keeps floor-standing speakers and head off it (top is at or above ear height); desktop or lifted speakers can sit on top."
            } else {
                "Auto-place keeps floor-standing speakers and the seat off it. Lifted or desktop speakers can sit on top; switch Listening location to Head position to sit over it."
            }
        }
        ObjectKind::Chair => "The seat can be on it; Auto-place keeps the speakers off it.",
        ObjectKind::Bookshelf => {
            "Open loaded bookshelf: scatters mids and treble more than a smooth cabinet. Speakers can sit on top."
        }
        ObjectKind::Cabinet => {
            "Auto-place keeps floor-standing speakers and the seat off it; lifted or stand-disabled speakers can sit on top."
        }
        ObjectKind::TvConsole => {
            "Low media console. Auto-place keeps floor-standing speakers and the seat off it; lifted or stand-disabled speakers can sit on top."
        }
        ObjectKind::Tv => {
            "Hard flat glass/acrylic screen at ear height: reflects mid and high frequencies strongly like a door leaf or pane of glass."
        }
        ObjectKind::Wall => {
            "Interior partition wall: blocks sound and reflects early reflections. Full floor-to-ceiling height by default (enter a lower Height for a half-wall). Rotate 90° to flip orientation. Low-frequency bass modes still use the outer room shape."
        }
        _ => "Auto-place keeps the speakers and the seat off it.",
    }
    .to_string()
}

fn build_object_card(layout: &Layout, k: usize, lock_x: bool, lock_y: bool) -> SelectionCard {
    let room = layout.room;
    let o = layout.objects[k];
    // Where a treatment piece is mounted, worked out once for the texts below.
    let mounted = o.kind.is_treatment().then(|| sph_core::mounting::mounting(room, &o));
    let what = object_what_text(layout, &o, mounted.as_ref());
    let size = if o.kind == ObjectKind::Window {
        // The glass: its width along the wall and how far it runs up the wall.
        let (z0, z1) = sph_core::openings::window_z(layout.room, &o);
        format!(
            "{} wide, glass {} tall (from {} to {} above the floor)",
            units::len(o.w.max(o.d)),
            units::len(z1 - z0),
            units::len(z0),
            units::len(z1)
        )
    } else if o.kind == ObjectKind::Opening {
        let top = sph_core::openings::opening_top(layout.room, &o.clamped(layout.room));
        format!("{} wide, {} tall (floor to {})", units::len(o.w.max(o.d)), units::len(top), units::len(top))
    } else if o.is_ceiling_panel() {
        // Its face seen from below, and how thick it is.
        format!("{} × {}, {} thick", units::len(o.w), units::len(o.d), o.thickness_text())
    } else if o.is_ceiling_soffit() {
        let (lo, hi) = mounted.as_ref().map_or_else(|| sph_core::treatment::treatment_box(room, &o), |m| m.panel);
        format!(
            "{} × {} × {} drop (from {} to {} above the floor)",
            units::len(o.w),
            units::len(o.d),
            units::len(hi[2] - lo[2]),
            units::len(lo[2]),
            units::len(hi[2])
        )
    } else if o.is_vertical_soffit() {
        let (lo, hi) = mounted.as_ref().map_or_else(|| sph_core::treatment::treatment_box(room, &o), |m| m.panel);
        format!(
            "{} × {} × {} tall (from {} to {} above the floor)",
            units::len(o.w),
            units::len(o.d),
            units::len(hi[2] - lo[2]),
            units::len(lo[2]),
            units::len(hi[2])
        )
    } else if o.kind == ObjectKind::Tv {
        let (z0, z1) = o.tv_z(layout.room);
        format!(
            "{} wide, screen {} tall (from {} to {} above the floor)",
            units::len(o.w.max(o.d)),
            units::len(z1 - z0),
            units::len(z0),
            units::len(z1)
        )
    } else if o.kind == ObjectKind::Wall {
        let h = o.wall_height(room);
        let ceil = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
        let kind_note = if o.h <= 0.0 || (h - ceil).abs() < 1e-3 { "full height" } else { "half-wall" };
        format!("{} × {} × {} high ({kind_note})", units::len(o.w), units::len(o.d), units::len(h))
    } else if o.kind.has_height() {
        format!("{} × {} × {} high", units::len(o.w), units::len(o.d), units::len(shown_height(layout.room, &o)))
    } else {
        format!("{} × {}", units::len(o.w), units::len(o.d))
    };
    let soaks = if o.disabled {
        String::new()
    } else if o.kind.is_opening() {
        let text = opening_absorption_text(layout.room, &o);
        if text.is_empty() {
            text
        } else {
            format!("\n{text}")
        }
    } else {
        let (types, floor) = (&layout.panel_types, layout.floor_covering);
        let absorbs = match &mounted {
            Some(m) => acoustics::treatment_absorption_on(room, &o, types, floor, m),
            None => acoustics::object_absorption_on(room, &o, types, floor),
        };
        absorbs
            .map(|a| 0.5 * (a[2] + a[3]))
            .filter(|a| *a > 0.05)
            .map(|a| {
                let area = if units::imperial() { format!("{:.0} sq ft", a * 10.764) } else { format!("{a:.1} m²") };
                format!("\nAbsorbs as much of the mids as {area} of open window.")
            })
            .unwrap_or_default()
    };
    let (mx, my, ..) = main_frame(room);
    SelectionCard {
            title: {
                let n = layout.object_display_name(k);
                if o.disabled { format!("{n} (disabled)") } else { n }
            },
            detail: format!(
                "{size} · {} from the left wall, {} from the front wall\n{what}{soaks}",
                units::len(o.x - mx),
                units::len(o.y - my)
            ),
            removable: true,
            reference: "Distances are to its left and front edges.".to_string(),
            x: units::field(o.x - mx),
            y: units::field(o.y - my),
            z: units::field(o.w),
            depth: units::field(o.d),
            labels: [
                "LEFT EDGE".into(),
                "FRONT EDGE".into(),
                "WIDTH".into(),
                if o.is_ceiling_panel() { "LENGTH" } else { "DEPTH" }.into(),
            ],
            tips: [
                "Distance from the left wall to its left edge (Enter to apply; supports math like 4.5/2 and units like 90cm)".into(),
                "Distance from the front wall to its front edge (Enter to apply; supports math and units)".into(),
                "Its size across the room, left to right (e.g. 1.6, 160cm, 60in)".into(),
                "Its size along the room, front to back (e.g. 0.9, 90cm, 36in)".into(),
            ],
            // A ceiling panel has no height to set: its thickness has its own field.
            height: if o.kind.has_height() && !o.is_ceiling_panel() {
                units::field(sph_core::object_group::shown_height_mounted(room, &o, mounted.as_ref()))
            } else {
                String::new()
            },
            disableable: true,
            disabled: o.disabled,
            // Auto-place moves no other objects.
            pinnable: o.kind.is_wall_panel(),
            pinned: o.kind.is_wall_panel() && o.pinned,
            // A door only rotates in a corner, to the other wall of it.
            rotatable: o.kind != ObjectKind::Door || sph_core::openings::door_in_corner(layout.room, &o),
            lock_x,
            lock_y,
            can_center_x: true,
            can_center_y: true,
            ..SelectionCard::default()
        }
}
