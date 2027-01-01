//! Room planner: predict, before measuring anything, how well a speaker layout will sound and
//! where the best spots in the room are.
//!
//! Everything here is simulation on the modal room model of [`crate::room`] (rectangular room,
//! rigid-ish walls, uniform low-frequency damping): the interactive top view of the app calls
//! [`analyze`] on every drag and [`heatmap`] in the background, so both exploit the separability
//! of the rectangular-room cosine modes for speed.
//!
//! Coordinates as in [`crate::room`]: x from the left wall, y from the front wall (the wall
//! behind the main speakers), z from the floor, metres; "left" as seen from the seat facing the
//! front wall.

mod analyze;
mod bass_eval;
pub(crate) use bass_eval::layout_points;
mod bass_fixed;
mod boundary;
pub mod calibration;
mod ceiling_reflections;
mod compromise;
mod early_score;
mod frame;
mod heatmap;
mod heatmap_general;
mod heatmap_speaker;
mod heatmap_speaker_general;
mod layout;
mod layout_spots;
mod optimize;
mod optimize_search;
mod optimize_treatment;
mod optimize_treatment_angled;
mod planner_bass;
mod planner_bass_components;
mod planner_mount;
mod planner_names;
mod planner_objects;
mod planner_objects_obb;
mod planner_objects_props;
mod planner_orient;
mod planner_side;
mod planner_sub;
mod planner_volume;
mod reflections;
mod scattered;
mod spacing;
mod speaker_set;
mod square_room;
mod tip_actions;
mod tip_fixes;
mod tips;
mod tips_room;
mod usable;
pub mod wall_construction;

#[cfg(test)]
mod extra_tests;
#[cfg(test)]
mod issues_30_35_tests;
#[cfg(test)]
mod optimize_keep_tests;
#[cfg(test)]
mod panel_face_tests;
#[cfg(test)]
mod panel_material_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tip_actions_tests;

pub use analyze::{analyze, analyze_drag, analyze_ready, prepare_analyze};
pub(crate) use bass_eval::is_front_main;
pub use bass_eval::{resolve_planner_bass_band, SEAT_PITCH_M};
pub use calibration::{
    build_calibration_from_fit, build_calibration_from_fit_with_wall, effective_rt60_s, footprints_match,
    interp_log_db, rooms_match, solve_base_rt60, solve_base_rt60_for_wall, RoomCalibration,
};
pub use compromise::{compute_compromise_ladder, max_layout_shift_m, CompromiseTier};
pub use frame::{listener_facing, snap8, Anchor, Dir};
pub use heatmap::{heatmap, heatmap_at_z, MapMask};
pub use optimize::blocked_by_objects;
pub use optimize_search::{optimize, optimize_keeping};
pub use optimize_treatment::{anything_to_place, auto_place, auto_place_keeping, panel_off_the_wall, Placement};
pub use planner_bass::{PlannerBassComponent, PlannerBassContext, SeatSpread};
pub use planner_mount::{
    BOOKSHELF_BELOW_TWEETER_M, DEFAULT_DESKTOP_STAND_M, DEFAULT_FLOOR_STAND_M, MAIN_ABOVE_TWEETER_M,
    SPEAKER_DEPTH_RANGE_M, SPEAKER_HEIGHT_RANGE_M, SPEAKER_WIDTH_RANGE_M, STAND_HEIGHT_MAX_M, STAND_HEIGHT_MIN_M,
    SUPPORT_SURFACE_TOL_M, TOWER_BELOW_TWEETER_M,
};
pub use planner_names::{
    default_speaker_label, default_speaker_name, sanitize_custom_name, speaker_phrase, truncate_label,
    MAX_CUSTOM_NAME_LEN,
};
pub use planner_objects::{
    Drapes, Mount, ObjectKind, Panel, RoomObject, SeatStyle, WindowSpec, AIR_GAP_MAX_M, CEILING_PANEL_SIZE_M,
    CEILING_PANEL_THICKNESS_RANGE_M, CEILING_SOFFIT_DROP_M, CEILING_SOFFIT_SIZE_M, MIN_TV_HEIGHT_M,
    OBJECT_HEIGHT_RANGE_M, PANEL_WIDTH_M, TV_BOTTOM_M,
};
pub use planner_objects_obb::normalize_angle_deg;
pub(crate) use planner_objects_obb::{
    angled_wall_backing, angled_wall_treatment, box_obb_corners_xy, obb_overlaps_xy, rotated_wall_treatment,
};
pub use planner_orient::{
    auto_sub_facing, baffle_right, clamp_speaker_pos, speaker_axis_3d, speaker_bass_pos, speaker_dir_xy,
    speaker_tilt_deg, speaker_toe_deg, sub_driver_free_gap_m, sub_driver_wall_gap, sub_facing_wall,
    sub_wall_loading_factor, AimFrame, BOOKSHELF_TILT_MAX_DEG, BOOKSHELF_TILT_MIN_DEG, MAIN_WIDTH_M, TOE_MAX_DEG,
    TOE_MIN_DEG, TOWER_TILT_MAX_DEG, TOWER_TILT_MIN_DEG,
};
pub use planner_side::{side_heatmap, side_heatmap_at, side_heatmap_on_axis, side_slice_pos, side_slice_x, SideAxis};
pub use planner_sub::{PlannedSubAlignment, PLANNER_AUTO_CROSSOVERS_HZ};
pub use planner_volume::{wave_volume, WaveVolume};
pub use spacing::{spacing, Spacing, SpacingFound, SpacingRules};
pub use speaker_set::{SetAsideSpeaker, SET_ASIDE_MAX};
pub use square_room::{
    build_playbook_layout, diagnose_square_room, SquarePlaybookAction, SquareRoomDiagnosis, StackedModeInfo,
};
pub use tip_actions::{
    preview_layout_for_action, wall_panel_object, wall_reflection_panel_coord, TipAction, TipSegment, TipSpotlight,
};
pub use usable::RoomRules;
pub use wall_construction::WallConstruction;

use bass_eval::*;
use boundary::*;
use ceiling_reflections::compute_ceiling_reflections;
use early_score::*;
use frame::{
    around, facing_lr, left_of, listener_facing_by, ray_to_wall, ray_to_wall_in, reflect, snap8_index, unit,
    wall_from_side, Frame, CORNER_GAP_M, DIRS8, R2,
};
use heatmap::{collapse_y, combine_aligned_power, eval_x_complex, eval_x_power};
use heatmap_general::{find_best_cell, heatmap_frequency, heatmap_seat_general};
use heatmap_speaker::{add_weighted, heatmap_speaker};
use heatmap_speaker_general::heatmap_speaker_general;
use optimize::*;
#[cfg(test)]
use planner_orient::{cabinet_fits, fit_cabinet};
use planner_orient::{
    cabinet_fits_oriented, fit_cabinet_oriented, speaker_bass_pos_in, speaker_clear_of_objects, sub_driver_wall_gap_in,
    sub_facing_wall_in,
};
use planner_sub::{sub_align_dt, sub_align_dt_by, SubEvalMode};
use reflections::*;
use spacing::*;
use tips::build_tips;
use usable::Usable;

use crate::channels::Role;
use crate::freq_limits::RatingFreqLimits;
use crate::lin_to_db;
#[cfg(test)]
use crate::room::SlopeWall;
use crate::room::{ModalModel, Point3, RoomDims, WallSegment};
use crate::score::{ramp, EqPlan};
use crate::sub_config::{CrossoverFilterMode, SubTune};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

const SPEED_OF_SOUND: f64 = crate::SPEED_OF_SOUND;
const MODAL_MAX_HZ: f64 = 320.0;
const CURVE_LO_HZ: f64 = 20.0;
const CURVE_HI_HZ: f64 = 250.0;
const SCORE_LO_HZ: f64 = 30.0;
/// Lower frequency of the bass score when no subwoofer is present (just above `BOOKSHELF_HP_HZ`,
/// matching `score::bass_low_edge_hz(45.0)`).
const BOOKSHELF_SCORE_LO_HZ: f64 = 50.0;
const SCORE_HI_HZ: f64 = 200.0;
/// Default preference-curve bass shelf, dB (matches `TargetCurve::default()`).
pub const DEFAULT_BASS_SHELF_DB: f64 = 4.0;

fn default_bass_shelf_db() -> f64 {
    DEFAULT_BASS_SHELF_DB
}

fn default_true() -> bool {
    true
}

fn default_seat_weights() -> [f64; 5] {
    crate::seat_weights::DEFAULT_SEAT_WEIGHTS
}
const NORM_LO_HZ: f64 = 40.0;
const NORM_HI_HZ: f64 = 160.0;
const BOOKSHELF_HP_HZ: f64 = 45.0;
const SUB_HP_HZ: f64 = 22.0;

/// Output frequency grid length (20–250 Hz at ~1/24 octave).
const OUT_POINTS: usize = 89;
/// Padding on each side of the fine grid for symmetric 1/6-octave smoothing (5 bins = 4/24.15 oct).
const SMOOTH_PAD: usize = 2;
pub(super) const FINE_POINTS: usize = OUT_POINTS + 2 * SMOOTH_PAD;

fn rating_limits_is_auto(r: &RatingFreqLimits) -> bool {
    r.is_auto()
}

/// One speaker in the plan.
///
/// `pos` is the reference point every distance is measured to:
/// - a main speaker (L, R, C, surrounds): the middle of its **front baffle**, where the drivers
///   are (`z` = tweeter height). The cabinet sits behind it, [`PlannedSpeaker::depth`] deep.
/// - a subwoofer: the **centre of its cabinet** (`z` = driver height); it is
///   [`PlannedSpeaker::depth`] wide and deep.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlannedSpeaker {
    pub role: Role,
    pub pos: Point3,
    /// Auto-place leaves it where it is.
    #[serde(default)]
    pub pinned: bool,
    /// Cabinet depth (subwoofers: width and depth), m; 0 = the type's typical size
    /// ([`PlannedSpeaker::depth`]).
    #[serde(default)]
    pub cabinet_m: f64,
    /// Main speakers: bookshelf on a stand, or a floor-standing tower.
    #[serde(default)]
    pub kind: SpeakerKind,
    /// Towers: height of the woofer(s), m (the middle of them when there are several); 0 = typical
    /// ([`TOWER_WOOFER_Z_M`]). The bass is radiated from there, not from the tweeter.
    #[serde(default)]
    pub woofer_z: f64,
    #[serde(default)]
    pub sub_tune: SubTune,
    #[serde(default)]
    pub disabled: bool,
    /// Horizontal toe angle for main speakers, degrees (`None` = auto-aim directly at the seat).
    /// `0°` = straight ahead (parallel to side walls); positive = toe-in toward the centre line;
    /// negative = toe-out away from the centre line. Ignored for subwoofers.
    #[serde(default)]
    pub toe_deg: Option<f64>,
    /// Vertical tilt angle for main speakers, degrees (`None` = auto-aim at ear height, clamped to
    /// [`PlannedSpeaker::tilt_range`]). `0°` = level/upright; positive = tilted up; negative =
    /// tilted down. Stand-mount/bookshelf speakers allow twice the tilt range of towers
    /// (`±20°` vs `±10°`). Ignored for subwoofers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt_deg: Option<f64>,
    /// Cardinal wall a subwoofer faces toward (`None` = auto-align parallel to the nearest wall,
    /// facing into the room). Ignored for main speakers.
    #[serde(default)]
    pub sub_facing: Option<Wall>,
    /// Stand-mount (bookshelf) speakers: hide/remove the floor stand (for desktop, shelf, or
    /// wall-bracket setups). Ignored for towers and subwoofers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stand_disabled: bool,
    /// Stand-mount (bookshelf) speakers: explicit stand / desktop riser height in metres (`None` =
    /// auto floor stand extending from the floor up to the cabinet bottom). Ignored when
    /// `stand_disabled` is true or for towers and subwoofers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand_height_m: Option<f64>,
    /// External cabinet width across the front baffle, m (`None` = default `MAIN_WIDTH_M` or sub depth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cabinet_w_m: Option<f64>,
    /// External cabinet height, m (`None` = default height for stand-mount / tower, or sub depth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cabinet_h_m: Option<f64>,
    /// Horizontal acoustic-axis offset on the front baffle from its centre (`+` = viewer's right,
    /// `−` = viewer's left), m (`None` = centred `0.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_x_m: Option<f64>,
    /// Vertical acoustic-axis (tweeter / sub driver) height above the cabinet bottom, m
    /// (`None` = type default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_y_m: Option<f64>,
    /// Compact key into [`Layout::names`] for a user-assigned custom name (`0` = unnamed).
    #[serde(default, skip_serializing_if = "planner_names::is_zero_u32")]
    pub name_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SpeakerKind {
    #[default]
    StandMount,
    Tower,
}

pub const MAIN_DEPTH_M: f64 = 0.25;
pub const TOWER_DEPTH_M: f64 = 0.32;
pub const TOWER_WOOFER_Z_M: f64 = 0.4;
pub const SUB_SIZE_M: f64 = 0.40;

impl PlannedSpeaker {
    pub const fn new(role: Role, pos: Point3) -> Self {
        Self {
            role,
            pos,
            pinned: false,
            cabinet_m: 0.0,
            kind: SpeakerKind::StandMount,
            woofer_z: 0.0,
            sub_tune: SubTune { delay_ms: 0.0, invert: false, phase_deg: 0.0, gain_db: 0.0 },
            disabled: false,
            toe_deg: None,
            tilt_deg: None,
            sub_facing: None,
            stand_disabled: false,
            stand_height_m: None,
            cabinet_w_m: None,
            cabinet_h_m: None,
            axis_x_m: None,
            axis_y_m: None,
            name_id: 0,
        }
    }

    pub fn is_active_sub(&self) -> bool {
        self.role.is_sub() && !self.disabled
    }

    pub fn is_active_main(&self) -> bool {
        !self.role.is_sub() && !self.disabled
    }

    pub fn is_tower(&self) -> bool {
        self.kind == SpeakerKind::Tower && !self.role.is_sub()
    }

    pub fn depth(&self) -> f64 {
        if self.cabinet_m.is_finite() && self.cabinet_m > 0.0 {
            self.cabinet_m.clamp(0.05, 1.5)
        } else if self.role.is_sub() {
            SUB_SIZE_M
        } else if self.is_tower() {
            TOWER_DEPTH_M
        } else {
            MAIN_DEPTH_M
        }
    }

    /// Height the bass comes from, m: a tower's woofers (moving up with the cabinet when lifted),
    /// otherwise `pos.z`.
    pub fn bass_z(&self) -> f64 {
        if !self.is_tower() {
            self.pos.z
        } else if self.woofer_z.is_finite() && self.woofer_z > 0.0 {
            self.woofer_z.clamp(0.05, 3.0)
        } else {
            (self.cabinet_bottom_z() + TOWER_WOOFER_Z_M).min(self.pos.z)
        }
    }

    /// Where the bass comes from: `pos` at [`PlannedSpeaker::bass_z`].
    pub fn bass_pos(&self) -> Point3 {
        Point3 { z: self.bass_z(), ..self.pos }
    }
}

/// Everything the planner knows about a room and what is in it.
///
/// Missing fields default (an older or hand-written file still loads).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub room: RoomDims,
    /// Listener's ears (main seat): where the measurement microphone goes, not the chair.
    pub seat: Point3,
    /// Auto-place leaves the seat where it is.
    pub seat_pinned: bool,
    /// How the listening location is shown (chair/sofa vs head position) and whether the head may
    /// sit above a desk top.
    #[serde(default)]
    pub seat_style: SeatStyle,
    pub speakers: Vec<PlannedSpeaker>,
    /// Listening area judged: 0 one seat, 1 a three-seat sofa (the seat and one seat either
    /// side, [`SEAT_PITCH_M`] apart), 2 five seats in a row.
    pub area: u8,
    /// Relative importance weights for the listening seats `[Center, Left, Right, FarL, FarR]`.
    /// Normalized over the active `area` seats; equal by default.
    #[serde(default = "default_seat_weights")]
    pub seat_weights: [f64; 5],
    /// Mains/sub crossover when a sub is present (LR24), Hz.
    pub crossover_hz: f64,
    /// Automatically pick the optimal crossover frequency (50–120 Hz) for the current layout.
    #[serde(default)]
    pub auto_crossover: bool,
    /// Crossover filter topology (`Lr24Both` vs `MainsFullRange`).
    #[serde(default)]
    pub crossover_mode: CrossoverFilterMode,
    #[serde(default = "default_true")]
    pub auto_align_subs: bool,
    #[serde(default = "default_true")]
    pub sub_use_delay: bool,
    /// Room EQ the user will apply afterwards (changes how dips vs peaks count).
    pub eq: EqPlan,
    /// User preference curve bass shelf (Harman in-room target, 0–10 dB; default +4 dB).
    #[serde(default = "default_bass_shelf_db")]
    pub bass_shelf_db: f64,
    /// Configurable lower/upper frequency limits for scoring and diagnostic hints (synced with Settings).
    #[serde(default, skip_serializing_if = "rating_limits_is_auto")]
    pub rating_limits: RatingFreqLimits,
    /// RT60 at low frequencies, s (typical furnished living room: 0.4; see [`Liveliness`]).
    pub rt60_s: f64,
    /// Furniture, doors and rugs: Auto-place keeps speakers and the seat off the ones that
    /// [block](ObjectKind::blocks). They don't change the predicted bass.
    pub objects: Vec<RoomObject>,
    /// Absorbing panels on the walls ([`Reflection::treated`]).
    pub panels: Vec<Panel>,
    /// Named panel types with typed-in absorption values, for treatment objects to use
    /// ([`RoomObject::panel_type`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::panel_type::saved_types")]
    pub panel_types: Vec<crate::panel_type::PanelType>,
    /// What covers the whole floor: the bare hard floor unless set.
    #[serde(default, skip_serializing_if = "crate::floor_covering::FloorCovering::is_hard")]
    pub floor_covering: crate::floor_covering::FloorCovering,
    /// Speakers a switch of speaker layout took away, most recent first: switching back restores
    /// them ([`Layout::with_speaker_preset`]). Saved so this survives a restart; left out of the
    /// file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<SetAsideSpeaker>,
    /// Custom name assigned to the listening seat (`""` = default name).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seat_name: String,
    /// Custom names assigned to speakers and room objects, keyed by `name_id`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub names: std::collections::BTreeMap<u32, String>,
    /// Optional measurement-derived RT60 and smooth bass response calibration from Measure mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<RoomCalibration>,
    /// Physical wall construction governing bass leakage, boundary share, and SBIR reflectivity.
    #[serde(default, skip_serializing_if = "WallConstruction::is_standard")]
    pub wall_construction: WallConstruction,
}

/// How much the room's furnishings soak up bass ringing, in words: each sets [`Layout::rt60_s`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveliness {
    /// Bare walls and floor, little furniture.
    Bare,
    /// A normally furnished living room (sofa, rug, curtains, shelves).
    Furnished,
    /// Bass traps or heavy treatment.
    Treated,
}

impl Liveliness {
    pub const ALL: [Liveliness; 3] = [Liveliness::Bare, Liveliness::Furnished, Liveliness::Treated];

    /// Low-frequency RT60, s.
    pub const fn rt60_s(self) -> f64 {
        match self {
            Liveliness::Bare => 0.7,
            Liveliness::Furnished => 0.4,
            Liveliness::Treated => 0.25,
        }
    }

    /// The setting nearest to `rt60_s` (on a log scale).
    pub fn nearest(rt60_s: f64) -> Self {
        let t = safe_rt60(rt60_s).ln();
        Self::ALL
            .into_iter()
            .min_by(|a, b| (a.rt60_s().ln() - t).abs().total_cmp(&(b.rt60_s().ln() - t).abs()))
            .unwrap()
    }
}

/// Starting layouts offered by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutPreset {
    Stereo,
    StereoSub,
    StereoTwoSubs,
    Surround51,
}

/// Room size presets offered by the UI: (name, dims).
pub const ROOM_PRESETS: [(&str, RoomDims); 4] = [
    ("Bedroom", RoomDims::new(3.2, 3.8, 2.5)),
    ("Studio", RoomDims::new(3.6, 4.8, 2.6)),
    ("Living room", RoomDims::new(4.5, 6.0, 2.6)),
    ("Home theater", RoomDims::new(5.0, 7.0, 2.8)),
];

/// Part scores, 0..100 (higher is better). `None` = does not apply to this layout.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Scores {
    /// Weighted total, 0..100.
    pub overall: f64,
    /// Bass smoothness at the seat / over the listening area (from the predicted roughness).
    pub bass: f64,
    /// Effective bass scoring frequency band `(lo_hz, hi_hz)`, or `None` when outside `rating_limits`
    /// (or the layout has no speakers).
    pub bass_band: Option<(f64, f64)>,
    /// Seat-to-seat consistency of the bass over the listening area (area > 0 only).
    pub consistency: Option<f64>,
    /// Stereo image: angle at the seat (ideal 60°), equal distances, symmetric surroundings
    /// (needs a Left and a Right speaker).
    pub image: Option<f64>,
    /// Speaker-boundary interference: how far the first boundary-cancellation dip of the main
    /// speakers lands from the 80–300 Hz region where it hurts most.
    pub boundary: f64,
    /// True when speaker-boundary interference was scored (at least one main speaker inside `rating_limits`).
    pub boundary_available: bool,
    /// Early-reflection quality (1–15 ms first-order walls, floor, ceiling), 0..100, or `None`
    /// when there are no active main speakers or reflections lie outside `rating_limits`.
    pub reflections: Option<f64>,
    /// Predicted bass roughness, dB (what `bass` is derived from).
    pub rough_db: f64,
}

/// Which wall, in the top view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wall {
    Left,
    Right,
    Front,
    Back,
}

/// First-reflection point of one speaker on one wall (mirror-image method), as heard at the seat.
///
/// Where a wall panel mounted on that wall takes the reflection, the point is on the panel's
/// front face, as the 3D simulation has it ([`crate::acoustics`]); `panel` says which panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reflection {
    pub speaker: usize,
    pub wall: Wall,
    /// The bounce point, m: on the wall, or on the front face of `panel`.
    pub x: f64,
    pub y: f64,
    /// Its height above the floor, m.
    pub z: f64,
    /// The point of the wall behind the bounce, m: the bounce point itself when it is on the wall.
    pub wall_x: f64,
    pub wall_y: f64,
    /// The wall panel whose front face the sound bounces off (index into `Layout::objects`);
    /// `None` when it bounces off the wall itself.
    pub panel: Option<usize>,
    /// The wall panel on this wall that takes the reflection when there is no bounce off a
    /// panel's face (index into `Layout::objects`): the one covering the wall's point, or else
    /// one a leg of the path passes through. `None` with `panel` set or when no panel takes it.
    pub through: Option<usize>,
    /// Extra path length vs the direct sound, m.
    pub extra_m: f64,
    /// Arrival after the direct sound, ms.
    pub delay_ms: f64,
    /// Level relative to the direct sound, dB: the loudest of the 1, 2 and 4 kHz octaves, with the
    /// speaker aimed at the seat (its directivity), the longer path and the absorption of the
    /// wall (or of a window or bay glass there, with its drapes) or of the panel that takes the
    /// reflection (that panel's own material, as the 3D simulation has it). ITU-R BS.1116 asks for ≤ −10 dB within the first 15 ms in critical listening rooms.
    pub level_db: f64,
    /// A [`Panel`] or a treatment piece covers the point, or a wall panel takes the reflection.
    pub covered: bool,
    /// It is `covered`, and what covers or takes it absorbs enough there: on average over the
    /// bands from 500 Hz up at least as much as a rug ([`crate::acoustics::treats_reflection`]).
    /// A panel type that absorbs little there leaves the reflection untreated.
    pub treated: bool,
}

/// ITU-R BS.1116 / EBU Tech 3276: reflections arriving within this time after the direct sound…
pub const EARLY_REFLECTION_MS: f64 = 15.0;
/// …should be at least this far below it (1–8 kHz), dB.
pub const EARLY_REFLECTION_DB: f64 = -10.0;

/// Where the sound of one speaker bounces off the floor on its way to the seat (mids and treble:
/// from the tweeter height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloorReflection {
    pub speaker: usize,
    pub x: f64,
    pub y: f64,
    /// A rug lies under it.
    pub on_rug: bool,
    /// A rug lies under it, or the floor has a covering that softens it as a rug does
    /// ([`crate::floor_covering::FloorCovering::treats_floor_reflection`]).
    pub treated: bool,
}

/// Where the sound of one speaker bounces off the ceiling on its way to the seat (mirror image of
/// the tweeter in the ceiling).
///
/// Where a ceiling panel takes the reflection, the point is on the panel's underside, as the 3D
/// simulation has it ([`crate::acoustics`]); `panel` says which panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CeilingReflection {
    pub speaker: usize,
    /// The bounce point, m: on the ceiling, or on the underside of `panel`.
    pub x: f64,
    pub y: f64,
    /// Its height above the floor, m.
    pub z: f64,
    /// The ceiling panel whose underside the sound bounces off (index into `Layout::objects`);
    /// `None` when it bounces off the ceiling itself.
    pub panel: Option<usize>,
    /// The ceiling panel a leg of the path passes through when there is no bounce off a panel's
    /// underside (index into `Layout::objects`): it takes the reflection, as a wall panel in a
    /// leg of a wall reflection does ([`Reflection::through`]). `None` with `panel` set.
    pub through: Option<usize>,
    /// Extra path length vs the direct sound, m.
    pub extra_m: f64,
    /// Arrival after the direct sound, ms.
    pub delay_ms: f64,
    /// A ceiling panel hangs under the ceiling's point
    /// ([`crate::treatment::covers_ceiling_reflection`]) or takes the reflection: the sound
    /// bounces off its underside, or a leg of the path passes through it.
    pub covered: bool,
    /// It is `covered`, and that panel absorbs enough there: on average over the bands from
    /// 500 Hz up at least as much as a rug ([`crate::acoustics::treats_reflection`]).
    pub treated: bool,
}

/// Speaker-boundary interference of one main speaker.
///
/// Its bass is loaded by the three nearest surfaces, the side wall, the wall behind or in front
/// of it and the floor: their reflections act back on the woofer and change the power it puts
/// into the room, with dips where reflections from several of them cancel together (Allison).
/// That is judged from the boundary power response ([`boundary_power_db`]), not just the nearest
/// wall's quarter-wave dip c/4d: two or three similar distances make one deep dip, distances
/// that differ spread it into shallow ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Boundary {
    pub speaker: usize,
    /// The wall nearest the front baffle, and the distance to it, m.
    pub wall: Wall,
    pub distance_m: f64,
    /// The surfaces loading the woofer: nearer side wall, nearer end wall (front or back) with
    /// their distances, and the distance to the floor (or the ceiling if nearer), m.
    pub side: (Wall, f64),
    pub end: (Wall, f64),
    pub floor_m: f64,
    /// Deepest dip of the boundary power response below its trend (40–300 Hz): Hz, dB (≤ 0).
    pub dip_hz: f64,
    pub dip_db: f64,
    /// RMS ripple of the boundary power response around its trend, dB.
    pub ripple_db: f64,
    /// First cancellation of the bounce off the floor, heard at the seat's ears, Hz (from the
    /// woofers of a tower).
    pub floor_hz: f64,
    /// Approximate baffle-step transition frequency (`115 / W`), Hz.
    pub baffle_step_hz: f64,
}

/// One of the room's lowest modes, with how strongly the seat sits in it.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomMode {
    pub hz: f64,
    pub n: [u32; 3],
    /// "Length 1st", "Width 2nd", "Height 1st", "Tangential (1,1,0)"…
    pub label: String,
    /// |mode shape| at the seat, 0 (in a null) .. 1 (at a peak).
    pub at_seat: f64,
    /// How long it rings once excited (60 dB decay), s: axial modes ring longest
    /// ([`crate::room::mode_damping_factor`]).
    pub t60_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipKind {
    Info,
    Good,
    Warn,
}

/// UI-agnostic Sound lab topic linked from a [`Tip`]'s `(i)` icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabTopic {
    GhostSpeakers,
    StandingWaves,
    TwoSubsVsOne,
    BackWallSofaTrap,
    RoomRatios,
    PortWallGap,
    FloorBounce,
    WhyRugsMissBass,
    StereoArrivalRace,
    SweetSpot,
    EarlyReflections,
    FastLateEcho,
    BassVsObjects,
    CutVsBoostEq,
    PanelAirGap,
    DeskConsoleBounce,
    DoorsGlassDrapes,
    AsymmetricWalls,
    HouseCurveVolume,
    AbsorptionVsDiffusion,
}

/// A short, actionable hint ("Seat 0.30 m from the back wall. Move it at least 1.00 m out.")
/// and, separately, why: the UI shows `text` and puts `detail` behind an (i) tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct Tip {
    pub kind: TipKind,
    /// One line: what is wrong (or right) and what to do.
    pub text: String,
    /// The reasoning and the numbers behind it ("" for none).
    pub detail: String,
    /// Related Sound lab topic, if any (UI maps this to its catalog index).
    pub topic: Option<LabTopic>,
    /// Visual spotlight targets on the floor plan and/or Bass-at-seat chart when hovered.
    pub spotlight: Option<TipSpotlight>,
    /// Concrete 1-click action that fixes or visualizes this tip.
    pub action: Option<TipAction>,
    /// Estimated overall score gain (`+N pts`) when executing `action`, if ≥ 1 point.
    pub expected_delta_pts: Option<f64>,
}

impl Tip {
    pub fn new(kind: TipKind, text: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            detail: detail.into(),
            topic: None,
            spotlight: None,
            action: None,
            expected_delta_pts: None,
        }
    }

    pub const fn with_topic(mut self, topic: LabTopic) -> Self {
        self.topic = Some(topic);
        self
    }

    pub fn with_spotlight(mut self, spotlight: TipSpotlight) -> Self {
        if !spotlight.is_empty() {
            self.spotlight = Some(spotlight);
        }
        self
    }

    pub fn with_action(mut self, action: TipAction) -> Self {
        self.action = Some(action);
        self
    }

    /// `text` and `detail` together (for searching and tests).
    pub fn full(&self) -> String {
        if self.detail.is_empty() {
            self.text.clone()
        } else {
            format!("{} {}", self.text, self.detail)
        }
    }
}

/// A main speaker whose direct path to the seat is blocked by a room wall (L/U cutout) or
/// tall furniture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OccludedSpeaker {
    /// Index into `Layout::speakers`.
    pub speaker: usize,
    /// `None` when blocked by an inner room wall (L-shape cutout or U-shape notch), or
    /// `Some(k)` for `Layout::objects[k]`.
    pub by_object: Option<usize>,
    /// Approximate midrange/treble diffraction loss (2 kHz Maekawa barrier loss), dB.
    pub loss_db: f64,
}

/// Everything the UI shows about a layout.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Analysis {
    pub scores: Scores,
    /// Predicted bass response at the seat (weighted power average over the listening area),
    /// 1/6-octave smoothed, on a log grid from 20 to 250 Hz: (Hz, dB), mean over 40–160 Hz at 0 dB.
    pub curve: Vec<(f64, f64)>,
    /// Per-component predicted bass curves (each main speaker and subwoofer separately) on the
    /// same 20–250 Hz grid and 0 dB reference, for live per-component inspection while planning.
    pub bass_components: Vec<PlannerBassComponent>,
    /// Multi-seat min/max bass envelope `(lo, hi)` when 2+ weighted seats are active.
    pub seat_spread: Option<SeatSpread>,
    /// User's preference target curve on the same 20–250 Hz grid: (Hz, dB), mean over 40–160 Hz at
    /// 0 dB so it overlays directly on [`Analysis::curve`].
    pub target_curve: Vec<(f64, f64)>,
    /// Angle the Left/Right pair spans at the seat, degrees.
    pub stereo_angle_deg: Option<f64>,
    /// |distance(L, seat) − distance(R, seat)|, m.
    pub distance_diff_m: Option<f64>,
    pub reflections: Vec<Reflection>,
    /// The first reflections off the wall the listener faces and the wall behind them, and any
    /// other bounce behind the listener (off the two walls behind them when they face a corner),
    /// as [`Analysis::reflections`] has them for the side walls. Only shown: no score counts them.
    pub end_reflections: Vec<Reflection>,
    /// One per non-sub speaker with an unblocked floor path.
    pub floor_reflections: Vec<FloorReflection>,
    /// One per non-sub speaker and ceiling facet its sound reaches the seat by.
    pub ceiling_reflections: Vec<CeilingReflection>,
    /// Main speakers whose direct line of sight to the seat is obstructed by a wall or furniture.
    pub occluded: Vec<OccludedSpeaker>,
    /// One per non-sub speaker.
    pub boundaries: Vec<Boundary>,
    /// The ~8 lowest modes.
    pub modes: Vec<RoomMode>,
    /// Schroeder frequency 2000·√(T/V), Hz: below it the room's modes decide the bass (what this
    /// model predicts); above it the room behaves statistically and the speaker's directivity and
    /// the reflections matter more ([`crate::acoustics`]).
    pub schroeder_hz: f64,
    /// Effective crossover frequency used (either `layout.crossover_hz` or chosen by `auto_crossover`).
    pub effective_crossover_hz: f64,
    /// Active per-subwoofer alignment and hardware translations (empty when no subs exist).
    pub sub_alignments: Vec<PlannedSubAlignment>,
    /// Bass roughness before auto-alignment (at geometric time-of-flight), dB, when auto-aligned.
    pub sub_align_rms_before_db: Option<f64>,
    /// Crossover summation efficiency before / after alignment, dB.
    pub sub_align_eff_before_db: Option<f64>,
    pub sub_align_eff_after_db: Option<f64>,
    /// Most important first, at most 6.
    pub tips: Vec<Tip>,
}

/// What a heatmap shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapKind {
    /// Quality of every spot as the listening seat, with the speakers where they are.
    Seat,
    /// Quality of every spot for speaker `index` (its mirror partner moved symmetrically about
    /// the seat's x when `mirror`), with the seat where it is.
    Speaker { index: usize, mirror: bool },
    /// Sound pressure of all speakers together at `hz`, at ear height: the standing-wave
    /// pattern. Values are dB relative to the room's mean; `phase` is filled.
    Frequency { hz: f64 },
    /// Clarity C50 in the mids (dB) if you sat at each spot, with the speakers where they are
    /// ([`crate::acoustics::clarity_map`]): NaN inside furniture taller than the ears. No best
    /// spot: clarity only grows toward the speakers.
    Clarity,
}

/// A map over the floor: `nx` × `ny` cells, row-major with row 0 at the front wall.
#[derive(Clone, Debug, PartialEq)]
pub struct Heatmap {
    pub kind: MapKind,
    pub nx: usize,
    pub ny: usize,
    /// For Seat / Speaker: quality 0..1 (1 best) at every cell, including spots the seat or
    /// speaker can't really go ([`MapMask`]: they just score as they would sound); NaN only for
    /// a speaker that doesn't exist. For Frequency: level in dB re the mean.
    pub values: Vec<f64>,
    /// Frequency maps only: phase of the pressure per cell, radians (for animating the wave).
    pub phase: Option<Vec<f64>>,
    /// Best cell centre the seat / speaker can really go ([`MapMask`]), m.
    pub best: Option<(f64, f64)>,
    /// Value at the current position of the seat / moved speaker (Seat / Speaker).
    pub current: Option<f64>,
}

/// What [`optimize`] may move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptimizeWhat {
    pub seat: bool,
    pub mains: bool,
    pub subs: bool,
}

/// Distances [`optimize_keeping`] keeps as they are (the distance locks of the Properties panel).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeepDistances {
    /// The distance between the Left and Right speakers.
    pub lr: bool,
    /// The distance from the seat to the Left and Right speakers (their mean).
    pub head: bool,
}
