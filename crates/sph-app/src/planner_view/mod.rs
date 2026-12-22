//! Room planner controller: owns the planner layout, answers every callback of the Slint
//! `Planner` global (`ui/planner_api.slint`), runs live analyses on drag, computes heatmaps
//! and Auto-place on background threads without blocking the UI, animates standing waves and
//! placement transitions, manages undo/redo, and persists `planner.json`.

mod auto_rules;
mod bass_panel;
mod bay;
mod ceiling;
mod ceiling_tools;
mod confirm;
mod distance_locks;
mod distance_ops;
mod drag;
mod group_actions;
mod group_tools;
mod item_edits;
mod item_ops;
mod mount_controls;
mod panel_types;
mod plan_pan;
mod render;
mod selection;
mod selection_actions;
mod sim_cost;
mod spatial;
mod speaker_card;
mod speaker_edits;
mod storage;
pub mod sub_controls;
mod toe_controls;

mod cards;
mod connect;
mod connect_maps;
mod connect_selection;
mod guides;
mod items;
mod patch;
mod pill_layout;
mod prepare;
mod setup;
mod shape;
mod shape_ext;
mod ux_helpers;
mod workers;

#[cfg(test)]
mod distance_tests;
#[cfg(test)]
mod group_actions_tests;
#[cfg(test)]
mod issues_30_35_tests;
#[cfg(test)]
mod shape_tests;
#[cfg(test)]
pub(crate) mod test_units;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use bass_panel::lab_id_for_topic;
pub use setup::{
    current_layout, has_user_layout, on_app_mode_changed, refresh_theme, refresh_units, set_bass_shelf_db,
    set_rating_limits, setup, show_info_toast, show_warning_toast,
};
pub(crate) use setup::{room_summary, snapshot_data};
pub use storage::SavedPlanner;
pub use sub_controls::{
    finish_set_sub_tune, live_set_sub_tune, set_sub_auto_align, set_sub_auto_crossover, set_sub_crossover_hz,
    set_sub_filter_mode, set_sub_use_delay,
};

use bass_panel::{build_modes, build_tips, curve_band_path, curve_path};
use cards::*;
use ceiling::{
    apply_ceiling_edit, build_ceiling_contours, ceiling_descriptions, ceiling_low_zone_frac, ceiling_run_state,
    ceiling_ui_state, parse_angle_deg,
};
use connect::connect_callbacks;
use connect_maps::connect_maps_and_actions;
use connect_selection::connect_shape_and_selection;
use distance_locks::{apply_item_move_with_locks, DistanceLocks};
use guides::*;
use items::*;
use patch::*;
use prepare::*;
use selection::{build_selected_cards, item_map_after_speaker_switch, SelectionState};
use setup::*;
use shape::*;
use shape_ext::*;
use workers::*;

use crate::{
    AppWindow, BayRect, Planner, PlannerBand, PlannerGuide, PlannerItem, PlannerMarker, PlannerMode, PlannerPanel,
    PlannerPoint, PlannerReflection, PlannerScore, PlannerSelectedCard, PlannerTip,
};
use render::{
    clarity_db, color_rgb, empty_image, render_heatmap, render_wave_frame, sample_heatmap_at_m, RampInfo,
    RenderedHeatmap, WaveField, FREQ_HI, FREQ_LO, QUALITY_HI, QUALITY_LO, QUALITY_MID,
};
use serde::{Deserialize, Serialize};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use sph_core::acoustics::{self, Acoustics, SimOptions, Surface, BAND_LABELS, NB};
use sph_core::channels::Role;
use sph_core::planner::{
    analyze, analyze_drag, analyze_ready, anything_to_place, auto_place_keeping, blocked_by_objects, heatmap,
    panel_off_the_wall, prepare_analyze, spacing, Analysis, Anchor, Boundary, Heatmap, KeepDistances, Layout,
    LayoutPreset, Liveliness, MapKind, MapMask, ObjectKind, OptimizeWhat, Placement, PlannedSpeaker, RoomObject,
    SeatStyle, SpacingFound, SpacingRules, TipKind, Wall, SEAT_PITCH_M, TOE_MAX_DEG, TOE_MIN_DEG,
};
use sph_core::room::{
    ray_hit_walls_2d, Bay, Ceiling, CutoutCorner, Footprint, Point3, RoomDims, SlopeWall, WallNotch, WallSegment,
    MIN_CUTOUT_M, MIN_WING_M,
};
use sph_core::score::EqPlan;
use sph_core::units;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::rc::{Rc, Weak as RcWeak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Margin kept between any item and a room wall, metres.
pub(super) const WALL_MARGIN_M: f64 = 0.05;
/// Maximum number of undo snapshots retained.
pub(super) const MAX_UNDO: usize = 100;
/// Heatmap grid density while dragging or scrubbing (fast live updates).
pub(super) const DRAG_CELLS_PER_M: f64 = 10.0;
/// Heatmap grid density when idle (sharper final map if fast enough).
pub(super) const IDLE_CELLS_PER_M: f64 = 14.0;
/// If a 10 cells/m job took longer than this, keep idle maps at 10 cells/m.
pub(super) const SLOW_MAP_THRESHOLD: Duration = Duration::from_millis(350);
/// Radius within which a "Try here (+N)" suggestion is offered, metres.
pub(super) const SUGGEST_RADIUS_M: f64 = 0.8;
/// Minimum score gain (in 0..100 points) to show a "Try here" suggestion.
pub(super) const SUGGEST_MIN_GAIN_PTS: f64 = 3.0;
/// Duration of marker-click move animation.
pub(super) const MARKER_ANIM_MS: u64 = 350;
/// Duration of Auto-place move animation.
pub(super) const AUTO_PLACE_ANIM_MS: u64 = 700;
/// Debounce delay before writing `planner.json`.
pub(super) const SAVE_DEBOUNCE_MS: u64 = 1000;
/// Delay after drag release before clearing the faded pre-drag curve.
pub(super) const GHOST_CLEAR_MS: u64 = 1500;
/// Standing-wave animation frame interval (~30 fps).
pub(super) const WAVE_FRAME_MS: u64 = 33;
/// Item transition animation frame interval (~60 fps).
pub(super) const MOVE_FRAME_MS: u64 = 16;
/// Minimum interval between live `analyze_drag` passes during pointer drags.
pub(super) const DRAG_ANALYZE_MS: u64 = 45;

pub(super) const LAYOUT_PRESET_NAMES: [&str; 4] = ["Stereo", "Stereo + sub", "Stereo + 2 subs", "5.1"];
pub(super) const LAYOUT_PRESETS: [LayoutPreset; 4] =
    [LayoutPreset::Stereo, LayoutPreset::StereoSub, LayoutPreset::StereoTwoSubs, LayoutPreset::Surround51];

// Active controller on the UI thread, reached by `upgrade_in_event_loop` from worker threads.
thread_local! {
    static ACTIVE: RefCell<RcWeak<RefCell<Controller>>> = const { RefCell::new(RcWeak::new()) };
}

pub(super) fn with_active(f: impl FnOnce(Rc<RefCell<Controller>>)) {
    let ctrl = ACTIVE.with(|slot| slot.borrow().upgrade());
    if let Some(ctrl) = ctrl {
        f(ctrl);
    }
}

/// Keeps the planner's state and timers alive for the lifetime of the window.
pub struct PlannerHandle {
    ctrl: Rc<RefCell<Controller>>,
}

impl Drop for PlannerHandle {
    fn drop(&mut self) {
        if let Ok(mut c) = self.ctrl.try_borrow_mut() {
            c.heatmap_cancel.store(true, Ordering::Relaxed);
            c.opt_cancel.store(true, Ordering::Relaxed);
            c.ac_cancel.store(true, Ordering::Relaxed);
            if c.save_dirty {
                c.save_dirty = false;
                c.saved_state().save();
            }
        }
    }
}

/// Map modes: 0 best seat, 1 best spot for a speaker, 2 standing waves, 3 clarity, 4 off.
pub(super) const MAP_OFF: i32 = 4;
pub(super) const MAP_CLARITY: i32 = 3;

/// Extension of exported room layouts.
pub(super) const LAYOUT_FILE_EXT: &str = "sphroom";

/// An exported room layout: room size, seat and speakers (with pins and cabinet sizes),
/// listening area and EQ plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct LayoutFile {
    pub(super) format: String,
    pub(super) version: u32,
    pub(super) layout: Layout,
}

impl LayoutFile {
    // Keeps the app's old name (Speaker Position Helper) so files saved before the rename open.
    const FORMAT: &'static str = "speaker-position-helper/room-layout";

    pub(super) fn new(layout: Layout) -> Self {
        Self { format: Self::FORMAT.to_string(), version: 1, layout }
    }

    pub(super) fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    /// Read an exported layout (or the app's own planner.json), made safe to use.
    pub(super) fn load(path: &std::path::Path) -> Result<Layout, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Self::parse(&raw)
    }

    pub(super) fn parse(raw: &str) -> Result<Layout, String> {
        let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("not a layout file ({e})"))?;
        let layout_value = value.get("layout").cloned().ok_or("no room layout in it")?;
        let layout: Layout = serde_json::from_value(layout_value).map_err(|e| format!("damaged layout ({e})"))?;
        let mut saved = SavedPlanner { layout, ..SavedPlanner::default() };
        saved.area_index = saved.layout.area as i32;
        saved.eq_index = saved.layout.eq.index();
        saved.sanitize();
        Ok(saved.layout)
    }
}

/// Position of the room's liveliness in the "Room sound" control (0 bare, 1 furnished, 2 treated).
pub(super) fn liveliness_index(rt60_s: f64) -> i32 {
    Liveliness::ALL.iter().position(|&l| l == Liveliness::nearest(rt60_s)).unwrap_or(1) as i32
}

pub(super) fn living_room_dims() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

pub(super) fn default_layout() -> Layout {
    Layout::preset(living_room_dims(), LayoutPreset::StereoSub)
}

// ------------------------------------------------------------------------------------------
// Undo / Redo stack
// ------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct UndoStack<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    limit: usize,
}

impl<T> UndoStack<T> {
    pub(super) fn new(limit: usize) -> Self {
        Self { undo: VecDeque::new(), redo: Vec::new(), limit: limit.max(1) }
    }

    pub(super) fn push(&mut self, previous: T) {
        if self.undo.len() >= self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(previous);
        self.redo.clear();
    }

    pub(super) fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo.pop_back()?;
        self.redo.push(current);
        Some(prev)
    }

    pub(super) fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        if self.undo.len() >= self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(current);
        Some(next)
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

// ------------------------------------------------------------------------------------------
// Pure UI/geometry helpers
// ------------------------------------------------------------------------------------------

pub(super) fn seat_color() -> Color {
    Color::from_rgb_u8(100, 116, 139) // #64748b
}

/// Distinct, high-contrast colour per speaker role (good in light and dark themes).
pub(super) fn role_color(role: Role, sub_ordinal: usize) -> Color {
    let (r, g, b) = match role {
        Role::Left => (59, 130, 246),                    // #3b82f6
        Role::Right => (239, 68, 68),                    // #ef4444
        Role::Center => (16, 185, 129),                  // #10b981
        Role::Sub if sub_ordinal == 0 => (139, 92, 246), // #8b5cf6
        Role::Sub => (168, 85, 247),                     // #a855f7
        Role::SurroundLeft => (245, 158, 11),            // #f59e0b
        Role::SurroundRight => (249, 115, 22),           // #f97316
        Role::RearLeft => (20, 184, 166),                // #14b8a6
        Role::RearRight => (6, 182, 212),                // #06b6d4
        Role::Other => (100, 116, 139),                  // #64748b
    };
    Color::from_rgb_u8(r, g, b)
}

pub(super) fn speaker_color(speakers: &[PlannedSpeaker], index: usize) -> Color {
    let Some(sp) = speakers.get(index) else { return seat_color() };
    let sub_ord = speakers[..index].iter().filter(|s| s.role.is_sub()).count();
    role_color(sp.role, sub_ord)
}

#[cfg(test)]
pub(super) fn role_long_base(role: Role) -> &'static str {
    match role {
        Role::Left => "Left speaker",
        Role::Right => "Right speaker",
        Role::Center => "Center speaker",
        Role::Sub => "Subwoofer",
        Role::SurroundLeft => "Surround left",
        Role::SurroundRight => "Surround right",
        Role::RearLeft => "Rear left",
        Role::RearRight => "Rear right",
        Role::Other => "Full-range speaker",
    }
}

/// Human-readable speaker name ("Left speaker", "Subwoofer", or "Subwoofer 2" when multiple).
#[cfg(test)]
pub(super) fn speaker_name(speakers: &[PlannedSpeaker], index: usize) -> String {
    let Some(sp) = speakers.get(index) else { return String::new() };
    let total_same = speakers.iter().filter(|s| s.role == sp.role).count();
    let base = role_long_base(sp.role);
    if total_same <= 1 {
        base.to_string()
    } else {
        let ord = speakers[..index].iter().filter(|s| s.role == sp.role).count() + 1;
        format!("{base} {ord}")
    }
}

/// Direction from `(from_x, from_y)` toward `(to_x, to_y)` in the contract's convention:
/// 0° = toward the back wall (+y), 90° = toward the right wall (+x), -90° = left (-x),
/// 180° = toward the front wall (-y).
pub(super) fn facing_angle_deg(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> f32 {
    let dx = to_x - from_x;
    let dy = to_y - from_y;
    if dx.abs() < 1e-9 && dy.abs() < 1e-9 {
        return 0.0;
    }
    dx.atan2(dy).to_degrees() as f32
}

/// Pick the first missing main speaker role in canonical order, else `Role::Other`.
pub(super) fn pick_next_main_role(speakers: &[PlannedSpeaker]) -> Role {
    const ORDER: [Role; 7] = [
        Role::Left,
        Role::Right,
        Role::Center,
        Role::SurroundLeft,
        Role::SurroundRight,
        Role::RearLeft,
        Role::RearRight,
    ];
    ORDER.into_iter().find(|r| !speakers.iter().any(|s| s.role == *r)).unwrap_or(Role::Other)
}

pub(super) fn verdict_text(overall: f64) -> &'static str {
    if overall >= 80.0 {
        "Excellent placement"
    } else if overall >= 65.0 {
        "Good placement"
    } else if overall >= 50.0 {
        "Could be better"
    } else {
        "Needs work"
    }
}

pub(super) fn wall_name(w: Wall) -> &'static str {
    match w {
        Wall::Left => "left",
        Wall::Right => "right",
        Wall::Front => "front",
        Wall::Back => "back",
    }
}

/// The height an item's card shows: for a window/door/TV, the top clamped cleanly under the
/// ceiling; for a wall panel its own height as it hangs, which a low ceiling can shorten.
pub(super) fn shown_height(room: RoomDims, o: &RoomObject) -> f64 {
    match o.kind {
        ObjectKind::Door => sph_core::openings::door_top(room, &o.clamped(room)),
        ObjectKind::Tv => o.tv_z(room).1,
        _ => sph_core::object_group::shown_height(room, o),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HeatmapJobRequest {
    pub(super) layout: Layout,
    pub(super) kind: MapKind,
    pub(super) cells_per_m: f64,
    pub(super) is_coarse: bool,
}

pub(super) struct MoveAnimation {
    pub(super) start: Layout,
    pub(super) target: Layout,
    pub(super) started_at: Instant,
    pub(super) duration: Duration,
    pub(super) last_analyze: Instant,
    pub(super) banner_on_finish: Option<PlannerTip>,
}

pub(super) struct Controller {
    pub(super) ui: Weak<AppWindow>,
    pub(super) layout: Layout,
    pub(super) analysis: Analysis,
    selection: SelectionState,
    pub(super) axis_locks: HashMap<usize, (bool, bool)>,
    pub(super) map_mode: i32,
    pub(super) map_freq: f64,
    pub(super) wave_playing: bool,
    pub(super) mirror_lock: bool,
    pub(super) lr_distance_lock: bool,
    pub(super) head_distance_lock: bool,
    pub(super) show_reflections: bool,
    pub(super) show_ceiling: bool,
    /// With Rays: the reflections off the walls in front of and behind the listener too.
    pub(super) show_end_reflections: bool,
    pub(super) show_intro: bool,
    /// The bay last taken away (saved), which turning the bay on brings back.
    pub(super) last_bay: Option<Bay>,
    /// The settings of Auto-place.
    pub(super) auto_rules: SpacingRules,
    /// Last bay removed per wall, so toggling a wall's bay back on restores its settings.
    pub(super) last_bays: [Option<Bay>; 4],
    /// Currently selected wall in the U-shape / multi-notch inspector.
    pub(super) active_notch_wall: SlopeWall,
    /// Currently selected wall in the bay window inspector.
    pub(super) active_bay_wall: SlopeWall,
    /// Whether the L-shape panel uses additive Wing entry (true) or subtractive Cutout entry (false).
    pub(super) l_ext_mode: bool,
    /// Latest floor-plan canvas scale (px/m) used for pill collision avoidance (0 = estimate).
    pub(super) canvas_ppm: f64,

    pub(super) items_model: Rc<VecModel<PlannerItem>>,
    pub(super) cards_model: Rc<VecModel<PlannerSelectedCard>>,
    pub(super) properties_show_all: bool,
    /// The panel type the editor shows.
    pub(super) panel_type_edit: Option<u32>,
    marker_actions: Vec<MarkerAction>,
    pub(super) bass_view_mode: i32,
    pub(super) current_curve: String,
    pub(super) ghost_curve: String,
    pub(super) banner_tip: Option<PlannerTip>,
    /// What the open confirmation pop-up does when confirmed.
    pending_confirm: Option<confirm::PendingConfirm>,

    pub(super) dragging: Option<usize>,
    pub(super) drag_start_layout: Option<Layout>,
    pub(super) sub_drag_start_layout: Option<Layout>,
    pub(super) orient_drag_start_layout: Option<Layout>,
    pub(super) resize_start_layout: Option<Layout>,

    pub(super) undo: UndoStack<Layout>,

    // Heatmap background worker coordination.
    pub(super) heatmap_gen: u64,
    pub(super) heatmap_running: bool,
    pub(super) heatmap_cancel: Arc<AtomicBool>,
    pub(super) heatmap_pending: Option<HeatmapJobRequest>,
    /// The map last asked for, while its job is running or waiting or its result is the one
    /// shown ([`Self::map_is_current`]).
    pub(super) heatmap_asked: Option<HeatmapJobRequest>,
    /// The map request whose finished result is held in `cached_heatmap`.
    pub(super) heatmap_for: Option<HeatmapJobRequest>,
    pub(super) cached_heatmap: Option<Heatmap>,
    pub(super) cached_ramp: Option<RampInfo>,
    pub(super) cached_wave: Option<WaveField>,
    pub(super) cached_is_coarse: bool,
    pub(super) last_drag_map_duration: Duration,

    // 3D acoustics background worker: the latest result and the layout it is for, the layout
    // being simulated, and the next one to simulate.
    pub(super) acoustics: Option<Acoustics>,
    pub(super) acoustics_for: Option<Layout>,
    pub(super) ac_running: bool,
    pub(super) ac_cancel: Arc<AtomicBool>,
    pub(super) ac_pending: Option<Layout>,

    // Auto-place background worker coordination.
    pub(super) optimizing: bool,
    pub(super) opt_gen: u64,
    pub(super) opt_cancel: Arc<AtomicBool>,

    // Room-mode worker: `analysis` is out of date while the modes of the layout's room are
    // being solved (`modes_pending`); at most one worker runs (`modes_running`).
    pub(super) modes_pending: bool,
    pub(super) modes_running: bool,
    /// Set when simulation work is deferred or interrupted while another app tab is active.
    pub(super) sim_dirty_while_hidden: bool,

    // Animations & timers (UI-thread owned).
    pub(super) move_anim: Option<MoveAnimation>,
    pub(super) move_timer: Timer,
    pub(super) wave_start: Instant,
    pub(super) wave_timer: Timer,
    pub(super) save_timer: Timer,
    pub(super) save_dirty: bool,
    pub(super) ghost_timer: Timer,
    pub(super) freq_timer: Timer,
    pub(super) toast_timer: Timer,
    pub(super) last_drag_analyze: Instant,
    pub(super) drag_analyze_timer: Timer,
}

impl Controller {
    fn distance_locks(&self) -> DistanceLocks {
        DistanceLocks { lr: self.lr_distance_lock, head: self.head_distance_lock }
    }

    pub(super) fn saved_state(&self) -> SavedPlanner {
        SavedPlanner {
            layout: self.layout.clone(),
            map_mode: self.map_mode,
            map_freq: self.map_freq,
            mirror_lock: self.mirror_lock,
            lr_distance_lock: self.lr_distance_lock,
            head_distance_lock: self.head_distance_lock,
            show_reflections: self.show_reflections,
            show_ceiling: self.show_ceiling,
            hide_end_reflections: !self.show_end_reflections,
            area_index: self.layout.area as i32,
            eq_index: self.layout.eq.index(),
            show_intro: self.show_intro,
            map_modes_version: 1,
            last_bay: self.last_bay,
            auto_rules: self.auto_rules,
        }
    }

    pub(super) fn current_map_kind(&self) -> Option<MapKind> {
        effective_map_kind(&self.layout, self.map_mode, self.selection.primary(), self.mirror_lock, self.map_freq)
    }

    pub(super) fn active_cached_heatmap(&self) -> Option<&Heatmap> {
        let want = self.current_map_kind()?;
        self.cached_heatmap.as_ref().filter(|hm| match (hm.kind, want) {
            (MapKind::Seat, MapKind::Seat) => true,
            (MapKind::Speaker { index: a, mirror: ma }, MapKind::Speaker { index: b, mirror: mb }) => {
                a == b && ma == mb
            }
            (MapKind::Frequency { hz: a }, MapKind::Frequency { hz: b }) => (a - b).abs() < 0.5,
            (MapKind::Clarity, MapKind::Clarity) => true,
            _ => false,
        })
    }

    /// Whether the map last asked for is the full map this layout needs: the same kind and
    /// resolution, for a layout that differs from this one in nothing such a map reads
    /// ([`Layout::same_map_as`]). An edit that leaves it so needs no new map.
    pub(super) fn map_is_current(&self) -> bool {
        match (self.current_map_kind(), &self.heatmap_asked) {
            (Some(kind), Some(asked)) => {
                asked.kind == kind
                    && !asked.is_coarse
                    && asked.cells_per_m == self.idle_cells_per_m()
                    && asked.layout.same_map_as(&self.layout, kind)
            }
            _ => false,
        }
    }

    pub(super) fn idle_cells_per_m(&self) -> f64 {
        if self.last_drag_map_duration > SLOW_MAP_THRESHOLD {
            DRAG_CELLS_PER_M
        } else {
            IDLE_CELLS_PER_M
        }
    }

    pub(super) fn cancel_optimize(&mut self) -> bool {
        if self.optimizing {
            self.opt_cancel.store(true, Ordering::Relaxed);
            self.opt_gen = self.opt_gen.wrapping_add(1);
            self.optimizing = false;
            true
        } else {
            false
        }
    }

    /// End a move that is still shown, if there is one: everything is at its target at once, and
    /// the move is an undo step as if it had been shown to the end. Returns whether there was one.
    pub(super) fn stop_move_animation(&mut self) -> bool {
        self.move_timer.stop();
        let Some(anim) = self.move_anim.take() else { return false };
        self.layout = anim.target;
        self.push_undo_step(anim.start);
        self.save_dirty = true;
        self.run_analyze();
        true
    }

    pub(super) fn stop_wave_animation(&mut self) {
        self.wave_timer.stop();
    }

    /// Analyse the layout, unless its room's modes still have to be solved. Then keep the last
    /// analysis, solve them on a worker thread, and let `on_modes_ready` analyse once cached.
    pub(super) fn run_analyze(&mut self) {
        spatial::layout_changed(&self.ui);
        if !analyze_ready(&self.layout) {
            self.modes_pending = true;
            if !self.modes_running {
                self.modes_running = true;
                spawn_modes_thread(self.ui.clone(), self.layout.clone());
            }
            return;
        }
        self.analyze_now();
    }

    /// Analyse the layout on this thread, solving its room's modes first if need be.
    pub(super) fn analyze_now(&mut self) {
        self.modes_pending = false;
        self.analysis = analyze(&self.layout);
        self.bass_view_mode = bass_panel::clamp_bass_view_mode(self.bass_view_mode, &self.analysis);
        self.current_curve = bass_panel::active_curve_path(&self.analysis, self.bass_view_mode);
    }

    /// Before an edit copies values out of `analysis` into the layout: bring it up to date,
    /// waiting for the room's modes if they are still being solved.
    pub(super) fn ensure_analysis(&mut self) {
        if self.modes_pending {
            self.analyze_now();
        }
    }

    pub(super) fn run_analyze_drag(&mut self) {
        spatial::layout_changed(&self.ui);
        if !analyze_ready(&self.layout) {
            self.modes_pending = true;
            if !self.modes_running {
                self.modes_running = true;
                spawn_modes_thread(self.ui.clone(), self.layout.clone());
            }
            return;
        }
        self.modes_pending = false;
        let xo_hint = Some(self.analysis.effective_crossover_hz);
        self.analysis = analyze_drag(&self.layout, xo_hint);
        self.bass_view_mode = bass_panel::clamp_bass_view_mode(self.bass_view_mode, &self.analysis);
        self.current_curve = bass_panel::active_curve_path(&self.analysis, self.bass_view_mode);
    }

    pub(super) fn push_undo_step(&mut self, previous: Layout) {
        if previous != self.layout {
            self.undo.push(previous);
        }
    }

    pub(super) fn sync_active_walls(&mut self) {
        let r = self.layout.room;
        if r.notch_on(self.active_notch_wall).is_none() {
            if let Some(w) = SlopeWall::ALL.into_iter().find(|&w| r.notch_on(w).is_some()) {
                self.active_notch_wall = w;
            }
        }
        if r.bay_on(self.active_bay_wall).is_none() {
            if let Some(w) = SlopeWall::ALL.into_iter().find(|&w| r.bay_on(w).is_some()) {
                self.active_bay_wall = w;
            }
        }
    }
}
