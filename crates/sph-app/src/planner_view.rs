//! Room planner controller: owns the planner layout, answers every callback of the Slint
//! `Planner` global (`ui/planner_api.slint`), runs live analyses on drag, computes heatmaps
//! and Auto-place on background threads without blocking the UI, animates standing waves and
//! placement transitions, manages undo/redo, and persists `planner.json`.

mod render;

use crate::{
    AppWindow, Planner, PlannerBand, PlannerCeilingContour, PlannerGuide, PlannerItem, PlannerMarker, PlannerMode,
    PlannerPanel, PlannerReflection, PlannerScore, PlannerTip,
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
    analyze, blocked_by_objects, heatmap, optimize, Analysis, Anchor, Boundary, Heatmap, Layout, LayoutPreset,
    Liveliness, MapKind, MapMask, ObjectKind, OptimizeWhat, Panel, PlannedSpeaker, RoomObject, SpeakerKind, TipKind,
    Wall, PANEL_WIDTH_M,
};
use sph_core::room::{
    Ceiling, CutoutCorner, Footprint, Point3, RidgeAxis, RoomDims, SlopeWall, MIN_CUTOUT_M, MIN_WING_M,
};
use sph_core::score::EqPlan;
use sph_core::units;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::{Rc, Weak as RcWeak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Margin kept between any item and a room wall, metres.
const WALL_MARGIN_M: f64 = 0.05;
/// Maximum number of undo snapshots retained.
const MAX_UNDO: usize = 100;
/// Heatmap grid density while dragging or scrubbing (fast live updates).
const DRAG_CELLS_PER_M: f64 = 10.0;
/// Heatmap grid density when idle (sharper final map if fast enough).
const IDLE_CELLS_PER_M: f64 = 14.0;
/// If a 10 cells/m job took longer than this, keep idle maps at 10 cells/m.
const SLOW_MAP_THRESHOLD: Duration = Duration::from_millis(350);
/// Radius within which a "Try here (+N)" suggestion is offered, metres.
const SUGGEST_RADIUS_M: f64 = 0.8;
/// Minimum score gain (in 0..100 points) to show a "Try here" suggestion.
const SUGGEST_MIN_GAIN_PTS: f64 = 3.0;
/// Duration of marker-click move animation.
const MARKER_ANIM_MS: u64 = 350;
/// Duration of Auto-place move animation.
const AUTO_PLACE_ANIM_MS: u64 = 700;
/// Debounce delay before writing `planner.json`.
const SAVE_DEBOUNCE_MS: u64 = 1000;
/// Delay after drag release before clearing the faded pre-drag curve.
const GHOST_CLEAR_MS: u64 = 1500;
/// Standing-wave animation frame interval (~30 fps).
const WAVE_FRAME_MS: u64 = 33;
/// Item transition animation frame interval (~60 fps).
const MOVE_FRAME_MS: u64 = 16;

const LAYOUT_PRESET_NAMES: [&str; 4] = ["Stereo", "Stereo + sub", "Stereo + 2 subs", "5.1"];
const LAYOUT_PRESETS: [LayoutPreset; 4] =
    [LayoutPreset::Stereo, LayoutPreset::StereoSub, LayoutPreset::StereoTwoSubs, LayoutPreset::Surround51];

// Active controller on the UI thread, reached by `upgrade_in_event_loop` from worker threads.
thread_local! {
    static ACTIVE: RefCell<RcWeak<RefCell<Controller>>> = const { RefCell::new(RcWeak::new()) };
}

fn with_active(f: impl FnOnce(Rc<RefCell<Controller>>)) {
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

// ------------------------------------------------------------------------------------------
// Persistence
// ------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlanner {
    pub layout: Layout,
    pub map_mode: i32,
    pub map_freq: f64,
    pub mirror_lock: bool,
    pub show_reflections: bool,
    pub show_ceiling: bool,
    pub area_index: i32,
    pub eq_index: i32,
    pub show_intro: bool,
    /// 1 since the Clarity map took mode 3 (Off moved to 4); 0 (missing) in older files.
    #[serde(default)]
    pub map_modes_version: u32,
}

/// Map modes: 0 best seat, 1 best spot for a speaker, 2 standing waves, 3 clarity, 4 off.
const MAP_OFF: i32 = 4;
const MAP_CLARITY: i32 = 3;

impl Default for SavedPlanner {
    fn default() -> Self {
        let layout = default_layout();
        Self {
            area_index: layout.area as i32,
            eq_index: layout.eq.index(),
            layout,
            map_mode: 0,
            map_freq: 45.0,
            mirror_lock: true,
            show_reflections: true,
            show_ceiling: true,
            show_intro: true,
            map_modes_version: 1,
        }
    }
}

impl SavedPlanner {
    fn path() -> Option<PathBuf> {
        crate::storage::file("planner.json")
    }

    pub fn load() -> Self {
        let mut s: Self = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        s.sanitize();
        s
    }

    /// Ensure loaded values are finite and inside valid bounds.
    fn sanitize(&mut self) {
        if !self.layout.room.is_valid() {
            self.layout.room = living_room_dims();
        }
        self.layout.room.width = self.layout.room.width.clamp(1.5, 15.0);
        self.layout.room.length = self.layout.room.length.clamp(1.5, 15.0);
        let fp = self.layout.room.footprint;
        match self.layout.room.ceiling {
            Ceiling::Flat => {
                self.layout.room.height = self.layout.room.height.clamp(1.5, 40.0);
                self.layout.room = self.layout.room.normalized();
            }
            Ceiling::Slanted { high_wall, high_height } => {
                self.layout.room = RoomDims::slanted(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    high_height.clamp(1.5, 40.0),
                    high_wall,
                )
                .with_footprint(fp)
                .normalized();
            }
            Ceiling::Gable { ridge, peak_height } => {
                self.layout.room = RoomDims::gable(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    peak_height.clamp(1.5, 40.0),
                    ridge,
                )
                .with_footprint(fp)
                .normalized();
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let max_run = 0.5 * self.layout.room.width.min(self.layout.room.length);
                self.layout.room = RoomDims::double_gable(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    flat_height.clamp(1.5, 40.0),
                    slope_run.clamp(0.05, max_run),
                )
                .with_footprint(fp)
                .normalized();
            }
        }
        if !self.layout.seat.x.is_finite() || !self.layout.seat.y.is_finite() || !self.layout.seat.z.is_finite() {
            self.layout.seat = Point3::new(self.layout.room.width * 0.5, self.layout.room.length * 0.62, 1.1);
        }
        self.layout.speakers.retain(|sp| sp.pos.x.is_finite() && sp.pos.y.is_finite() && sp.pos.z.is_finite());
        self.layout.clamp_into_room();
        if self.map_modes_version < 1 && self.map_mode == 3 {
            self.map_mode = MAP_OFF; // Off was 3 before the Clarity map
        }
        self.map_modes_version = 1;
        self.map_mode = self.map_mode.clamp(0, MAP_OFF);
        self.map_freq = if self.map_freq.is_finite() { self.map_freq.clamp(20.0, 200.0) } else { 45.0 };
        self.area_index = self.area_index.clamp(0, 2);
        self.eq_index = self.eq_index.clamp(0, 2);
        self.layout.area = self.area_index as u8;
        self.layout.eq = EqPlan::from_index(self.eq_index);
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let _ = self.save_to(&path);
    }

    fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json)?;
        if std::fs::rename(&tmp, path).is_err() {
            // Fallback if Windows briefly locks the destination file.
            std::fs::write(path, &json)?;
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(())
    }
}

/// Extension of exported room layouts.
const LAYOUT_FILE_EXT: &str = "sphroom";

/// An exported room layout: room size, seat and speakers (with pins and cabinet sizes),
/// listening area and EQ plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct LayoutFile {
    format: String,
    version: u32,
    layout: Layout,
}

impl LayoutFile {
    // Keeps the app's old name (Speaker Position Helper) so files saved before the rename open.
    const FORMAT: &'static str = "speaker-position-helper/room-layout";

    fn new(layout: Layout) -> Self {
        Self { format: Self::FORMAT.to_string(), version: 1, layout }
    }

    fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    /// Read an exported layout (or the app's own planner.json), made safe to use.
    fn load(path: &std::path::Path) -> Result<Layout, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Self::parse(&raw)
    }

    fn parse(raw: &str) -> Result<Layout, String> {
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
fn liveliness_index(rt60_s: f64) -> i32 {
    Liveliness::ALL.iter().position(|&l| l == Liveliness::nearest(rt60_s)).unwrap_or(1) as i32
}

fn living_room_dims() -> RoomDims {
    RoomDims::new(4.5, 6.0, 2.6)
}

fn default_layout() -> Layout {
    Layout::preset(living_room_dims(), LayoutPreset::StereoSub)
}

// ------------------------------------------------------------------------------------------
// Undo / Redo stack
// ------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct UndoStack<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    limit: usize,
}

impl<T> UndoStack<T> {
    fn new(limit: usize) -> Self {
        Self { undo: VecDeque::new(), redo: Vec::new(), limit: limit.max(1) }
    }

    fn push(&mut self, previous: T) {
        if self.undo.len() >= self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(previous);
        self.redo.clear();
    }

    fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo.pop_back()?;
        self.redo.push(current);
        Some(prev)
    }

    fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        if self.undo.len() >= self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(current);
        Some(next)
    }

    fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

// ------------------------------------------------------------------------------------------
// Pure UI/geometry helpers
// ------------------------------------------------------------------------------------------

fn seat_color() -> Color {
    Color::from_rgb_u8(100, 116, 139) // #64748b
}

/// Distinct, high-contrast colour per speaker role (good in light and dark themes).
fn role_color(role: Role, sub_ordinal: usize) -> Color {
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

fn speaker_color(speakers: &[PlannedSpeaker], index: usize) -> Color {
    let Some(sp) = speakers.get(index) else { return seat_color() };
    let sub_ord = speakers[..index].iter().filter(|s| s.role.is_sub()).count();
    role_color(sp.role, sub_ord)
}

fn role_long_base(role: Role) -> &'static str {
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
fn speaker_name(speakers: &[PlannedSpeaker], index: usize) -> String {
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
fn facing_angle_deg(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> f32 {
    let dx = to_x - from_x;
    let dy = to_y - from_y;
    if dx.abs() < 1e-9 && dy.abs() < 1e-9 {
        return 0.0;
    }
    dx.atan2(dy).to_degrees() as f32
}

/// Pick the first missing main speaker role in canonical order, else `Role::Other`.
fn pick_next_main_role(speakers: &[PlannedSpeaker]) -> Role {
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

/// Convert `Analysis::curve` (20–250 Hz, dB) to SVG path commands in the 1000 × 300 view box:
/// `x = 1000 · log(f/20) / log(250/20)`, `y = 150 − 10 · dB` clamped to `0..=300`.
fn curve_path(curve: &[(f64, f64)]) -> String {
    let log_span = (250.0_f64 / 20.0).ln();
    let mut s = String::with_capacity(curve.len() * 14);
    let mut first = true;
    for &(f, db) in curve {
        if !f.is_finite() || !db.is_finite() || f <= 0.0 {
            continue;
        }
        if !(19.5..=255.0).contains(&f) {
            continue;
        }
        let x = (1000.0 * (f / 20.0).ln() / log_span).clamp(0.0, 1000.0);
        let y = (150.0 - 10.0 * db).clamp(0.0, 300.0);
        if first {
            let _ = write!(s, "M {x:.1} {y:.1}");
            first = false;
        } else {
            let _ = write!(s, " L {x:.1} {y:.1}");
        }
    }
    s
}

fn verdict_text(overall: f64) -> &'static str {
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

fn wall_name(w: Wall) -> &'static str {
    match w {
        Wall::Left => "left",
        Wall::Right => "right",
        Wall::Front => "front",
        Wall::Back => "back",
    }
}

/// Parse a typed length (current units, or any unit typed with it) within `min..=max` m; text
/// still showing `current` gives `current` back exactly.
fn parse_len(text: &str, current: f64, min: f64, max: f64) -> Option<f64> {
    let v = units::parse_field(text, current)?;
    (v.is_finite() && (min..=max).contains(&v)).then_some(v)
}

fn parse_room_dims(w: &str, l: &str, h: &str, current: RoomDims) -> Option<RoomDims> {
    let min_h = if matches!(current.ceiling, Ceiling::Flat) { 1.5 } else { 0.5 };
    let dims = RoomDims {
        width: parse_len(w, current.width, 1.5, 15.0)?,
        length: parse_len(l, current.length, 1.5, 15.0)?,
        height: parse_len(h, current.height, min_h, 40.0)?,
        ceiling: current.ceiling,
        footprint: current.footprint,
    }
    .normalized();
    dims.is_valid().then_some(dims)
}

fn ceiling_ui_state(r: RoomDims) -> (i32, i32, f64) {
    match r.ceiling {
        Ceiling::Flat => (0, SlopeWall::Back.index() as i32, r.height),
        Ceiling::Slanted { high_wall, high_height } => (1, high_wall.index() as i32, high_height),
        Ceiling::Gable { ridge, peak_height } => (2, ridge.index() as i32, peak_height),
        Ceiling::DoubleGable { flat_height, .. } => (3, 0, flat_height),
    }
}

fn ceiling_run_state(r: RoomDims) -> (f64, f32, String) {
    match r.ceiling {
        Ceiling::DoubleGable { slope_run, .. } => {
            let half_min = 0.5 * r.width.min(r.length);
            let run = slope_run.clamp(0.05, half_min);
            // Fraction of the smaller cross-section occupied by the central flat roof.
            let flat_w = (r.width - 2.0 * run).max(0.0);
            let flat_l = (r.length - 2.0 * run).max(0.0);
            let flat_frac = ((1.0 - run / half_min.max(1e-6)) * 0.85).clamp(0.0, 0.82) as f32;
            let flat_label = if flat_w > 0.05 && flat_l > 0.05 {
                format!("Flat {} × {}", units::len(flat_w), units::len(flat_l))
            } else {
                "Pyramid peak".to_string()
            };
            (run, flat_frac, flat_label)
        }
        _ => (0.0, 0.0, String::new()),
    }
}

fn apply_ceiling_edit(current: RoomDims, kind: i32, dir: i32, high_text: &str) -> Option<RoomDims> {
    let (cur_kind, _, cur_high) = ceiling_ui_state(current);
    let fp = current.footprint;
    let next = match kind {
        0 => RoomDims::new(current.width, current.length, current.mean_height().clamp(1.5, 40.0)).with_footprint(fp),
        1 => {
            let high_wall = SlopeWall::from_index(dir.clamp(0, 3) as usize);
            if cur_kind == 0 {
                let lo = current.height.min(2.0).clamp(0.5, 39.5);
                let hi = (current.height + 0.8).clamp(lo.max(1.5) + 0.2, 40.0);
                RoomDims::slanted(current.width, current.length, lo, hi, high_wall).with_footprint(fp)
            } else {
                let hi = parse_len(high_text, cur_high, 0.5, 40.0)?;
                RoomDims::slanted(current.width, current.length, current.height, hi, high_wall)
                    .with_footprint(fp)
                    .normalized()
            }
        }
        2 => {
            let ridge = RidgeAxis::from_index(dir.clamp(0, 1) as usize);
            if cur_kind == 0 {
                let lo = current.height.min(2.0).clamp(0.5, 39.5);
                let hi = (current.height + 0.8).clamp(lo.max(1.5) + 0.2, 40.0);
                RoomDims::gable(current.width, current.length, lo, hi, ridge).with_footprint(fp)
            } else {
                let hi = parse_len(high_text, cur_high, 0.5, 40.0)?;
                RoomDims::gable(current.width, current.length, current.height, hi, ridge)
                    .with_footprint(fp)
                    .normalized()
            }
        }
        3 => {
            let half_min = 0.5 * current.width.min(current.length);
            let default_run = (0.25 * current.width.min(current.length)).clamp(0.35, half_min);
            if cur_kind == 0 {
                let lo = current.height.min(1.5).clamp(0.5, 39.5);
                let hi = current.height.max(lo + 0.8).clamp(1.5, 40.0);
                RoomDims::double_gable(current.width, current.length, lo, hi, default_run)
                    .with_footprint(fp)
                    .normalized()
            } else {
                let hi = parse_len(high_text, cur_high, 0.5, 40.0)?;
                let run = match current.ceiling {
                    Ceiling::DoubleGable { slope_run, .. } => slope_run,
                    _ => default_run,
                };
                RoomDims::double_gable(current.width, current.length, current.height, hi, run)
                    .with_footprint(fp)
                    .normalized()
            }
        }
        _ => return None,
    };
    next.is_valid().then_some(next)
}

fn shape_ui_state(r: RoomDims) -> (i32, i32, f64, f64, f64) {
    match r.footprint {
        Footprint::Rectangle => (0, CutoutCorner::BackRight.index() as i32, 0.0, 0.0, 0.0),
        Footprint::LShape { corner, cut_width, cut_length } => (1, corner.index() as i32, cut_width, cut_length, 0.0),
        Footprint::UShape { side, notch_width, notch_depth, notch_offset } => {
            (2, side.index() as i32, notch_width, notch_depth, notch_offset)
        }
    }
}

fn apply_shape_edit(current: RoomDims, kind: i32, orient: i32, cut_w_text: &str, cut_l_text: &str) -> Option<RoomDims> {
    let (cur_kind, _, cur_cw, cur_cl, cur_off) = shape_ui_state(current);
    let mut base = current;
    let next = match kind {
        0 => base.with_footprint(Footprint::Rectangle),
        1 => {
            let corner = CutoutCorner::from_index(orient.clamp(0, 3) as usize);
            let max_cw = (base.width - MIN_WING_M).max(MIN_CUTOUT_M);
            let max_cl = (base.length - MIN_WING_M).max(MIN_CUTOUT_M);
            let (cw, cl) = if cur_kind != 1 {
                ((base.width * 0.42).clamp(MIN_CUTOUT_M, max_cw), (base.length * 0.42).clamp(MIN_CUTOUT_M, max_cl))
            } else {
                (
                    parse_len(cut_w_text, cur_cw, MIN_CUTOUT_M, max_cw)?,
                    parse_len(cut_l_text, cur_cl, MIN_CUTOUT_M, max_cl)?,
                )
            };
            base.with_footprint(Footprint::LShape { corner, cut_width: cw, cut_length: cl })
        }
        2 => {
            let side = SlopeWall::from_index(orient.clamp(0, 3) as usize);
            let fb = matches!(side, SlopeWall::Front | SlopeWall::Back);
            let min_along = 2.0 * MIN_WING_M + MIN_CUTOUT_M;
            if cur_kind != 2 {
                // Ensure the room is wide enough along the notched wall for two wings + a notch.
                if fb && base.width < min_along {
                    base.width = (min_along + 0.4).min(15.0);
                } else if !fb && base.length < min_along {
                    base.length = (min_along + 0.4).min(15.0);
                }
            }
            let (along, perp) = if fb { (base.width, base.length) } else { (base.length, base.width) };
            if along < min_along - 1e-6 {
                return None;
            }
            let max_nw = (along - 2.0 * MIN_WING_M).max(MIN_CUTOUT_M);
            let max_nd = (perp - MIN_WING_M).max(MIN_CUTOUT_M);
            let (nw, nd, off) = if cur_kind != 2 {
                ((along * 0.36).clamp(MIN_CUTOUT_M, max_nw), (perp * 0.36).clamp(MIN_CUTOUT_M, max_nd), 0.0)
            } else {
                (
                    parse_len(cut_w_text, cur_cw, MIN_CUTOUT_M, max_nw)?,
                    parse_len(cut_l_text, cur_cl, MIN_CUTOUT_M, max_nd)?,
                    cur_off,
                )
            };
            base.with_footprint(Footprint::UShape { side, notch_width: nw, notch_depth: nd, notch_offset: off })
        }
        _ => return None,
    }
    .normalized();
    next.is_valid().then_some(next)
}

fn apply_cutout_resize(current: RoomDims, cw: f64, cl: f64, offset: f64) -> Option<RoomDims> {
    if !cw.is_finite() || !cl.is_finite() || !offset.is_finite() {
        return None;
    }
    let next = match current.footprint {
        Footprint::Rectangle => return None,
        Footprint::LShape { corner, .. } => {
            current.with_footprint(Footprint::LShape { corner, cut_width: cw, cut_length: cl })
        }
        Footprint::UShape { side, .. } => {
            current.with_footprint(Footprint::UShape { side, notch_width: cw, notch_depth: cl, notch_offset: offset })
        }
    }
    .normalized();
    next.is_valid().then_some(next)
}

fn shape_area_and_hint(r: RoomDims) -> (String, String) {
    let area = r.floor_area();
    let area_label = if units::imperial() { format!("{:.0} sq ft", area * 10.76391) } else { format!("{area:.1} m²") };
    let hint = match r.footprint {
        Footprint::Rectangle => String::new(),
        Footprint::LShape { corner, .. } => {
            let cname = match corner {
                CutoutCorner::FrontLeft => "Front-left",
                CutoutCorner::FrontRight => "Front-right",
                CutoutCorner::BackLeft => "Back-left",
                CutoutCorner::BackRight => "Back-right",
            };
            format!("{cname} cutout · click a corner above or drag the amber corner on the plan.")
        }
        Footprint::UShape { side, .. } => {
            let sname = match side {
                SlopeWall::Front => "Front-wall",
                SlopeWall::Back => "Back-wall",
                SlopeWall::Left => "Left-wall",
                SlopeWall::Right => "Right-wall",
            };
            format!("{sname} notch · click a side above or drag the notch edges on the plan.")
        }
    };
    (area_label, hint)
}

/// Parse a typed slope angle in degrees (e.g. `"13.1"`, `"13.1°"`, `"13,1 deg"`), `0..=75°`.
fn parse_angle_deg(text: &str) -> Option<f64> {
    let cleaned = text.trim().replace(',', ".");
    let cleaned = cleaned.trim_end_matches(|c: char| c == '°' || c.is_ascii_alphabetic() || c.is_whitespace());
    let v: f64 = cleaned.parse().ok()?;
    (v.is_finite() && (0.0..=75.0).contains(&v)).then_some(v)
}

/// Standing-headroom reference threshold: 2.0 m (metric) or 6′ 6″ (imperial).
fn headroom_threshold_m(imperial: bool) -> f64 {
    if imperial {
        6.5 * 0.3048
    } else {
        2.0
    }
}

/// Compact height label for iso-height contour lines on the top-down floor plan.
fn format_contour_height(h_m: f64, imperial: bool) -> String {
    if imperial {
        let total_in = (h_m / 0.0254).round() as i64;
        let (ft, inch) = (total_in / 12, total_in % 12);
        if inch == 0 {
            format!("{ft}′")
        } else {
            format!("{ft}′ {inch}″")
        }
    } else if (h_m * 10.0 - (h_m * 10.0).round()).abs() < 0.05 {
        format!("{h_m:.1} m")
    } else {
        format!("{h_m:.2} m")
    }
}

/// Fraction (`0..=1`) of the ceiling slope run where height is below standing headroom.
fn ceiling_low_zone_frac(r: RoomDims) -> f32 {
    if r.is_flat() {
        return 0.0;
    }
    let hr = headroom_threshold_m(units::imperial());
    let lo = r.min_height();
    let hi = r.max_height();
    if lo >= hr {
        0.0
    } else if hi <= hr {
        1.0
    } else {
        ((hr - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
    }
}

/// Iso-height contour lines across the floor plan for sloped and gable ceilings.
fn build_ceiling_contours(r: RoomDims) -> Vec<PlannerCeilingContour> {
    if r.is_flat() {
        return Vec::new();
    }
    let r = r.normalized();
    let lo = r.min_height();
    let hi = r.max_height();
    let dh = hi - lo;
    if dh < 0.05 {
        return Vec::new();
    }
    let imp = units::imperial();
    let step = if imp {
        if dh <= 1.8 {
            0.3048 // 1 ft
        } else if dh <= 4.2 {
            0.6096 // 2 ft
        } else {
            0.9144 // 3 ft
        }
    } else if dh <= 0.9 {
        0.25
    } else if dh <= 2.8 {
        0.5
    } else {
        1.0
    };

    let hr = headroom_threshold_m(imp);
    let mut levels: Vec<(f64, bool)> = Vec::new();
    let first_k = (lo / step).floor() as i64 + 1;
    let last_k = (hi / step).ceil() as i64 - 1;
    for k in first_k..=last_k {
        let h = k as f64 * step;
        let t = (h - lo) / dh;
        if (0.10..=0.90).contains(&t) {
            let is_hr = (h - hr).abs() < 0.04;
            levels.push((h, is_hr));
        }
    }
    // Always include the standing-headroom boundary line when the ceiling crosses it cleanly.
    let t_hr = (hr - lo) / dh;
    if (0.08..=0.92).contains(&t_hr) && !levels.iter().any(|&(h, _)| (h - hr).abs() < step * 0.35) {
        levels.push((hr, true));
        levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    }

    let mut out = Vec::new();
    let w = r.width as f32;
    let l = r.length as f32;
    for (h, is_hr) in levels {
        let t = ((h - lo) / dh) as f32;
        let label =
            if is_hr { format!("{} headroom", format_contour_height(h, imp)) } else { format_contour_height(h, imp) };
        match r.ceiling {
            Ceiling::Flat => {}
            Ceiling::Slanted { high_wall, .. } => {
                let (x1, y1, x2, y2) = match high_wall {
                    SlopeWall::Back => (0.0, t * l, w, t * l),
                    SlopeWall::Front => (0.0, (1.0 - t) * l, w, (1.0 - t) * l),
                    SlopeWall::Right => (t * w, 0.0, t * w, l),
                    SlopeWall::Left => ((1.0 - t) * w, 0.0, (1.0 - t) * w, l),
                };
                out.push(PlannerCeilingContour { x1, y1, x2, y2, label: label.into(), low_headroom: is_hr });
            }
            Ceiling::Gable { ridge, .. } => match ridge {
                RidgeAxis::FrontToBack => {
                    let xa = 0.5 * t * w;
                    let xb = (1.0 - 0.5 * t) * w;
                    out.push(PlannerCeilingContour {
                        x1: xa,
                        y1: 0.0,
                        x2: xa,
                        y2: l,
                        label: label.clone().into(),
                        low_headroom: is_hr,
                    });
                    out.push(PlannerCeilingContour {
                        x1: xb,
                        y1: 0.0,
                        x2: xb,
                        y2: l,
                        label: label.into(),
                        low_headroom: is_hr,
                    });
                }
                RidgeAxis::LeftToRight => {
                    let ya = 0.5 * t * l;
                    let yb = (1.0 - 0.5 * t) * l;
                    out.push(PlannerCeilingContour {
                        x1: 0.0,
                        y1: ya,
                        x2: w,
                        y2: ya,
                        label: label.clone().into(),
                        low_headroom: is_hr,
                    });
                    out.push(PlannerCeilingContour {
                        x1: 0.0,
                        y1: yb,
                        x2: w,
                        y2: yb,
                        label: label.into(),
                        low_headroom: is_hr,
                    });
                }
            },
            Ceiling::DoubleGable { slope_run, .. } => {
                let d = t * (slope_run as f32).min(0.5 * w.min(l));
                let x0 = d;
                let x1 = (w - d).max(x0);
                let y0 = d;
                let y1 = (l - d).max(y0);
                out.push(PlannerCeilingContour {
                    x1: x0,
                    y1: y0,
                    x2: x1,
                    y2: y0,
                    label: label.into(),
                    low_headroom: is_hr,
                });
                out.push(PlannerCeilingContour {
                    x1: x0,
                    y1,
                    x2: x1,
                    y2: y1,
                    label: SharedString::default(),
                    low_headroom: is_hr,
                });
                out.push(PlannerCeilingContour {
                    x1: x0,
                    y1: y0,
                    x2: x0,
                    y2: y1,
                    label: SharedString::default(),
                    low_headroom: is_hr,
                });
                out.push(PlannerCeilingContour {
                    x1,
                    y1: y0,
                    x2: x1,
                    y2: y1,
                    label: SharedString::default(),
                    low_headroom: is_hr,
                });
            }
        }
    }
    out
}

/// Human-readable measurement tips, pitch info, and span for sloped/gable ceilings.
struct CeilingDescriptions {
    pitch_tip: String,
    low_wall_tip: String,
    high_wall_tip: String,
    span_label: String,
    measure_hint: String,
}

fn ceiling_descriptions(r: RoomDims) -> CeilingDescriptions {
    let r = r.normalized();
    let deg = r.slope_angle_deg();
    let tan = deg.to_radians().tan();
    let grade_pct = tan * 100.0;
    let pitch_12 = tan * 12.0;
    let span = r.slope_span();
    let span_label = if span > 0.0 { units::len(span) } else { String::new() };
    match r.ceiling {
        Ceiling::Flat => CeilingDescriptions {
            pitch_tip: String::new(),
            low_wall_tip: String::new(),
            high_wall_tip: String::new(),
            span_label: String::new(),
            measure_hint: String::new(),
        },
        Ceiling::Slanted { high_wall, .. } => {
            let hi_w = high_wall.name();
            let lo_w = high_wall.opposite().name();
            CeilingDescriptions {
                pitch_tip: format!(
                    "Ceiling pitch: {deg:.1}° ({grade_pct:.0}% grade · {pitch_12:.1}:12 roof pitch) across {span_label}.\nType an angle in degrees (e.g. from a phone level app) to compute the {hi_w} wall height from the {lo_w} wall."
                ),
                low_wall_tip: format!(
                    "Measure straight up from the floor to the ceiling at the {lo_w} wall (lowest wall). Press Enter to apply."
                ),
                high_wall_tip: format!(
                    "Measure straight up from the floor to the ceiling at the {hi_w} wall (highest wall). Press Enter to apply."
                ),
                span_label,
                measure_hint: format!(
                    "Measure floor-to-ceiling at the {lo_w} (low) and {hi_w} (high) walls, or type the angle."
                ),
            }
        }
        Ceiling::Gable { ridge, .. } => {
            let eaves = match ridge {
                RidgeAxis::FrontToBack => "Left & Right",
                RidgeAxis::LeftToRight => "Front & Back",
            };
            CeilingDescriptions {
                pitch_tip: format!(
                    "Roof pitch: {deg:.1}° ({grade_pct:.0}% grade · {pitch_12:.1}:12) on both slopes.\nType an angle in degrees (e.g. from a phone level app) to compute the centre peak height from the outer walls."
                ),
                low_wall_tip: format!(
                    "Measure straight up from the floor to where the ceiling meets the {eaves} walls (eave height). Press Enter to apply."
                ),
                high_wall_tip: "Measure straight up from the floor to the highest centre ridge (peak height). Press Enter to apply."
                    .to_string(),
                span_label,
                measure_hint: format!(
                    "Measure at the {eaves} walls and the centre peak, or type the roof pitch angle."
                ),
            }
        }
        Ceiling::DoubleGable { slope_run, .. } => {
            let flat_w = (r.width - 2.0 * slope_run).max(0.0);
            let flat_l = (r.length - 2.0 * slope_run).max(0.0);
            let deck = if flat_w > 0.05 && flat_l > 0.05 {
                format!("flat centre {} × {}", units::len(flat_w), units::len(flat_l))
            } else {
                "pyramid hip peak".to_string()
            };
            CeilingDescriptions {
                pitch_tip: format!(
                    "4-way attic pitch: {deg:.1}° ({grade_pct:.0}% grade · {pitch_12:.1}:12) across {} on all four sides ({deck}).\nType an angle in degrees to compute the slope run from wall height and flat top.",
                    units::len(slope_run)
                ),
                low_wall_tip: "Measure straight up from the floor to the knee wall where all four roof slopes begin (eave height). Press Enter to apply."
                    .to_string(),
                high_wall_tip: "Measure straight up from the floor to the central flat ceiling deck. Press Enter to apply."
                    .to_string(),
                span_label,
                measure_hint: format!(
                    "4-way gable with {deck}. Set knee wall, flat top, and either angle or horizontal slope run."
                ),
            }
        }
    }
}

/// Ease-out cubic interpolation curve (`0..=1` → `0..=1`).
fn ease_out_cubic(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Linearly interpolate seat and speaker positions between two layouts with matching speakers.
fn lerp_layout(from: &Layout, to: &Layout, t: f64) -> Layout {
    let mut out = to.clone();
    let mix = |a: f64, b: f64| a + (b - a) * t;
    out.seat = Point3::new(mix(from.seat.x, to.seat.x), mix(from.seat.y, to.seat.y), mix(from.seat.z, to.seat.z));
    for (sp, (a, b)) in out.speakers.iter_mut().zip(from.speakers.iter().zip(&to.speakers)) {
        sp.pos = Point3::new(mix(a.pos.x, b.pos.x), mix(a.pos.y, b.pos.y), mix(a.pos.z, b.pos.z));
    }
    out
}

/// Clamp `(x, y)` inside `room` with `WALL_MARGIN_M` from every outer or inner wall.
fn clamp_xy(room: RoomDims, x: f64, y: f64) -> (f64, f64) {
    let p = room.clamp(Point3::new(x, y, 0.5 * room.max_height()), WALL_MARGIN_M);
    (p.x, p.y)
}

/// Number of items on the plan: the seat, the speakers, then the objects.
fn item_count(layout: &Layout) -> usize {
    1 + layout.speakers.len() + layout.objects.len()
}

/// The object behind item `item_idx`, if it is one.
fn object_index(layout: &Layout, item_idx: usize) -> Option<usize> {
    item_idx.checked_sub(1 + layout.speakers.len()).filter(|&k| k < layout.objects.len())
}

/// Item index of object `k`.
fn object_item(layout: &Layout, k: usize) -> usize {
    1 + layout.speakers.len() + k
}

/// Move item `item_idx` (0 = seat, >= 1 = speaker) to `(x, y)` and mirror its partner when
/// enabled (about the mirror axis as it was before the move: through the seat along the way it
/// faces, so a pair dragged behind or level with the seat stays symmetric).
fn apply_item_move(layout: &mut Layout, item_idx: usize, x: f64, y: f64, mirror_lock: bool) {
    if let Some(k) = object_index(layout, item_idx) {
        // An object: (x, y) is its centre; all of it stays inside the room.
        let o = layout.objects[k];
        let moved = RoomObject { x: x - 0.5 * o.w, y: y - 0.5 * o.d, ..o };
        layout.objects[k] = moved.clamped(layout.room);
        return;
    }
    let (nx, ny) = clamp_xy(layout.room, x, y);
    if item_idx == 0 {
        layout.seat.x = nx;
        layout.seat.y = ny;
        return;
    }
    let sp_idx = item_idx - 1;
    if sp_idx >= layout.speakers.len() {
        return;
    }
    let partner = if mirror_lock { layout.mirror_of(sp_idx) } else { None };
    let mirrored = layout.mirror_point(Point3::new(nx, ny, layout.speakers[sp_idx].pos.z));
    layout.speakers[sp_idx].pos.x = nx;
    layout.speakers[sp_idx].pos.y = ny;
    if let Some(partner) = partner {
        let (mx, my) = clamp_xy(layout.room, mirrored.x, mirrored.y);
        layout.speakers[partner].pos.x = mx;
        layout.speakers[partner].pos.y = my;
    }
}

/// The mirror axis clipped to the room `(x1, y1, x2, y2)`, the anchor the seat faces, and a
/// label for it.
struct Orientation {
    axis: (f32, f32, f32, f32),
    anchor: Anchor,
    label: String,
}

fn orientation_of(layout: &Layout) -> Orientation {
    let room = layout.room;
    let s = layout.seat;
    let a = layout.mirror_axis();
    // Distance from the seat to the nearest room wall (outer or inner) going along `u`.
    let reach = |u: (f64, f64)| -> f64 { room.ray_hit_wall_2d(s.x, s.y, u.0, u.1).map_or(0.0, |(t, _)| t.max(0.0)) };
    let fwd = reach(a);
    let back = reach((-a.0, -a.1));
    let anchor = layout.anchor();
    let has_pair = layout.speakers.iter().any(|sp| sp.role == Role::Left)
        && layout.speakers.iter().any(|sp| sp.role == Role::Right);
    let label = if has_pair {
        format!("Seat faces the speakers, toward the {}", anchor.name())
    } else {
        format!("Seat faces the {}", anchor.name())
    };
    Orientation {
        axis: (
            (s.x - a.0 * back) as f32,
            (s.y - a.1 * back) as f32,
            (s.x + a.0 * fwd) as f32,
            (s.y + a.1 * fwd) as f32,
        ),
        anchor,
        label,
    }
}

/// Which `MapKind` corresponds to the current UI mode, selection, mirror lock and frequency.
fn effective_map_kind(
    layout: &Layout,
    map_mode: i32,
    selected: Option<usize>,
    mirror_lock: bool,
    map_freq: f64,
) -> Option<MapKind> {
    match map_mode {
        0 => Some(MapKind::Seat),
        1 => {
            let sp_idx = selected
                .and_then(|s| s.checked_sub(1))
                .filter(|&i| i < layout.speakers.len())
                .or_else(|| layout.speakers.iter().position(|s| !s.role.is_sub()))
                .or_else(|| (!layout.speakers.is_empty()).then_some(0))?;
            Some(MapKind::Speaker { index: sp_idx, mirror: mirror_lock })
        }
        2 => Some(MapKind::Frequency { hz: map_freq.clamp(20.0, 200.0) }),
        MAP_CLARITY => layout.speakers.iter().any(|s| !s.role.is_sub()).then_some(MapKind::Clarity),
        _ => None,
    }
}

/// Whether dragging `item_idx` invalidates a heatmap of `kind`.
///
/// The Seat map does not depend on where the seat sits, the Speaker map of speaker `i` does
/// not depend on where `i` (or its mirrored partner) sits, and the Frequency map (pressure at
/// ear height) does not depend on where the seat sits horizontally.
fn heatmap_depends_on_item(kind: MapKind, item_idx: usize, layout: &Layout) -> bool {
    if object_index(layout, item_idx).is_some() {
        // Objects don't change the bass, only where the best spot can go (and clarity).
        return !matches!(kind, MapKind::Frequency { .. });
    }
    match kind {
        // The speakers aim at the seat, so everything counts.
        MapKind::Clarity => true,
        MapKind::Seat => item_idx != 0,
        MapKind::Speaker { index, mirror } => {
            if item_idx == 0 {
                true
            } else {
                let sp = item_idx - 1;
                sp != index && !(mirror && layout.mirror_of(index) == Some(sp))
            }
        }
        MapKind::Frequency { .. } => item_idx != 0,
    }
}

fn map_caption(kind: Option<MapKind>, layout: &Layout) -> String {
    match kind {
        None => String::new(),
        Some(MapKind::Seat) => "Where you would sit best".to_string(),
        Some(MapKind::Speaker { index, mirror }) => {
            let name = speaker_name(&layout.speakers, index);
            let subject = if name.starts_with("Subwoofer ") { name } else { format!("the {name}") };
            let partner = mirror.then(|| layout.mirror_of(index)).flatten();
            match partner.and_then(|p| layout.speakers.get(p)) {
                Some(other) => format!("Where {subject} sounds best ({} follows, mirrored)", other.role.name()),
                None => format!("Where {subject} sounds best"),
            }
        }
        Some(MapKind::Frequency { hz }) => format!("Bass at {hz:.0} Hz: red = loud, blue = quiet"),
        Some(MapKind::Clarity) => "Clarity if you sat here (C50, mids)".to_string(),
    }
}

fn build_items(layout: &Layout, selected: Option<usize>) -> Vec<PlannerItem> {
    let mut items = Vec::with_capacity(1 + layout.speakers.len());
    items.push(PlannerItem {
        kind: 0,
        label: SharedString::default(),
        name: "Listening seat".into(),
        color: seat_color(),
        x: layout.seat.x as f32,
        y: layout.seat.y as f32,
        angle: {
            let f = layout.facing();
            facing_angle_deg(0.0, 0.0, f.0, f.1)
        },
        selected: selected == Some(0),
        mirrored: false,
        pinned: layout.seat_pinned,
        depth: 0.0,
        width: 0.0,
    });
    for (i, sp) in layout.speakers.iter().enumerate() {
        items.push(PlannerItem {
            kind: if sp.role.is_sub() { 2 } else { 1 },
            label: sp.role.short().into(),
            name: speaker_name(&layout.speakers, i).into(),
            color: speaker_color(&layout.speakers, i),
            x: sp.pos.x as f32,
            y: sp.pos.y as f32,
            angle: facing_angle_deg(sp.pos.x, sp.pos.y, layout.seat.x, layout.seat.y),
            selected: selected == Some(i + 1),
            mirrored: layout.mirror_of(i).is_some(),
            pinned: sp.pinned,
            depth: sp.depth() as f32,
            width: 0.0,
        });
    }
    for (k, o) in layout.objects.iter().enumerate() {
        let (cx, cy) = o.centre();
        // Doors: hinge in the corner nearest a room corner (0 top-left, 90 top-right, …).
        let right = cx > layout.room.width * 0.5;
        let bottom = cy > layout.room.length * 0.5;
        let angle = match (right, bottom) {
            (false, false) => 0.0,
            (true, false) => 90.0,
            (true, true) => 180.0,
            (false, true) => 270.0,
        };
        items.push(PlannerItem {
            kind: match o.kind {
                ObjectKind::Rug => 4,
                ObjectKind::Door => 5,
                _ => 3,
            },
            label: o.kind.name().into(),
            name: o.kind.name().into(),
            color: Color::from_rgb_u8(100, 116, 139),
            x: cx as f32,
            y: cy as f32,
            angle,
            selected: selected == Some(object_item(layout, k)),
            mirrored: false,
            pinned: false,
            depth: o.d as f32,
            width: o.w as f32,
        });
    }
    items
}

fn pick_worst_boundary(boundaries: &[Boundary]) -> Option<&Boundary> {
    // The deepest dip in the bass a main speaker puts into the room.
    boundaries.iter().min_by(|a, b| a.dip_db.total_cmp(&b.dip_db))
}

fn build_scores(layout: &Layout, analysis: &Analysis) -> Vec<PlannerScore> {
    let sc = &analysis.scores;
    let mut rows = Vec::with_capacity(4);

    rows.push(PlannerScore {
        label: "Bass smoothness".into(),
        value: sc.bass.clamp(0.0, 100.0) as f32,
        available: true,
        detail: format!("±{:.1} dB at the seat", sc.rough_db).into(),
        tip: "Roughness of the predicted bass at the seat: deviation from a straight trend over 30–200 Hz, 1/6-octave smoothed, after the room EQ you plan. Lower ±dB means fewer peaks and dips.".into(),
    });

    if layout.area > 0 {
        let val = sc.consistency.unwrap_or(0.0);
        let detail = if sc.consistency.is_some() {
            let seats = if layout.area == 1 { "the 3 seats" } else { "the 5 seats" };
            if val >= 80.0 {
                format!("Even across {seats}")
            } else if val >= 60.0 {
                format!("Moderate shift across {seats}")
            } else {
                format!("Varies strongly across {seats}")
            }
        } else {
            "Not available".to_string()
        };
        rows.push(PlannerScore {
            label: "Seat-to-seat".into(),
            value: val.clamp(0.0, 100.0) as f32,
            available: sc.consistency.is_some(),
            detail: detail.into(),
            tip: "How much the bass differs from seat to seat: the spread of the response across the seats (Welti & Devantier's mean spatial variance). Higher is more even.".into(),
        });
    }

    let image_detail = if sc.image.is_some() {
        let mut parts = Vec::new();
        let occ_reason = |by_object: Option<usize>| match by_object {
            None => "wall".to_string(),
            Some(k) => layout.objects.get(k).map_or("furniture", |o| o.kind.name()).to_lowercase(),
        };
        let li = layout.speakers.iter().position(|s| s.role == Role::Left);
        let ri = layout.speakers.iter().position(|s| s.role == Role::Right);
        let l_occ = li.and_then(|i| analysis.occluded.iter().find(|o| o.speaker == i));
        let r_occ = ri.and_then(|i| analysis.occluded.iter().find(|o| o.speaker == i));
        match (l_occ, r_occ) {
            (Some(lo), Some(ro)) => {
                let lr = occ_reason(lo.by_object);
                let rr = occ_reason(ro.by_object);
                if lr == rr {
                    parts.push(format!("Left and Right blocked by {lr}"));
                } else {
                    parts.push("Left and Right blocked".to_string());
                }
            }
            (Some(lo), None) => parts.push(format!("Left blocked by {}", occ_reason(lo.by_object))),
            (None, Some(ro)) => parts.push(format!("Right blocked by {}", occ_reason(ro.by_object))),
            (None, None) => {}
        }
        if let Some(ang) = analysis.stereo_angle_deg {
            parts.push(format!("{ang:.0}°"));
        }
        if l_occ.is_none() && r_occ.is_none() {
            if let Some(diff) = analysis.distance_diff_m {
                if diff < 0.005 {
                    parts.push("equal distances".to_string());
                } else {
                    parts.push(format!("distances equal within {}", units::short(diff)));
                }
            }
        }
        parts.join(" · ")
    } else {
        "Add Left and Right speakers".to_string()
    };
    rows.push(PlannerScore {
        label: "Stereo image".into(),
        value: sc.image.unwrap_or(0.0).clamp(0.0, 100.0) as f32,
        available: sc.image.is_some(),
        detail: image_detail.into(),
        tip: "Stereo angle at the seat (60° ideal, ITU-R BS.775), equal distances to the ears (±1 cm ideal), equal \
              side-wall gaps, and clear line of sight to both speakers."
            .into(),
    });

    let boundary_detail = match pick_worst_boundary(&analysis.boundaries) {
        Some(b) => {
            let floor = analysis.boundaries.iter().map(|b| b.floor_hz).fold(f64::INFINITY, f64::min);
            format!("dip {} dB at {:.0} Hz · floor bounce {:.0} Hz", signed_db(b.dip_db), b.dip_hz, floor)
        }
        None => "No main speakers".to_string(),
    };
    rows.push(PlannerScore {
        label: "Wall & floor bounce".into(),
        value: sc.boundary.clamp(0.0, 100.0) as f32,
        available: !analysis.boundaries.is_empty(),
        detail: boundary_detail.into(),
        tip: "Speaker-boundary interference (Allison effect): the floor and the two nearest walls reflect each woofer's output back at it and cancel it at some frequencies. Similar distances to the three stack the cancellations into one deep dip; different distances spread it out. The floor bounce on the way to your ears counts for a quarter.".into(),
    });

    rows
}

fn build_tips(analysis: &Analysis, banner: Option<&PlannerTip>) -> Vec<PlannerTip> {
    let mut out = Vec::with_capacity(analysis.tips.len() + usize::from(banner.is_some()));
    if let Some(b) = banner {
        out.push(b.clone());
    }
    for t in &analysis.tips {
        let kind = match t.kind {
            TipKind::Info => 0,
            TipKind::Good => 1,
            TipKind::Warn => 2,
        };
        out.push(PlannerTip { kind, text: t.text.clone().into(), detail: t.detail.clone().into() });
    }
    out
}

fn build_modes(analysis: &Analysis) -> Vec<PlannerMode> {
    analysis
        .modes
        .iter()
        .map(|m| PlannerMode {
            freq: format!("{:.0} Hz", m.hz).into(),
            label: m.label.clone().into(),
            strength: (m.at_seat as f32).clamp(0.0, 1.0),
            hz: m.hz as f32,
            // One decimal: the damping model is not finer than that.
            ring: format!("{:.1} s", m.t60_s).into(),
        })
        .collect()
}

/// What the floating card of the selected item shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct SelectionCard {
    title: String,
    detail: String,
    removable: bool,
    /// What every distance of this item is measured to.
    reference: String,
    pinned: bool,
    /// Edit-field texts in the current units: from the left wall, from the front wall, height,
    /// cabinet depth ("" = no depth field).
    x: String,
    y: String,
    z: String,
    depth: String,
    /// A main speaker: it can be a stand-mount or a tower.
    kind_editable: bool,
    tower: bool,
    /// Tower woofer height in the current units ("" unless a tower).
    woofer: String,
    /// Labels and hover tips of the four fields.
    labels: [String; 4],
    tips: [String; 4],
    /// Seat and speakers: Auto-place can be told to leave it.
    pinnable: bool,
    /// Furniture: its height in the current units ("" for the rest).
    height: String,
}

fn field_labels(depth: bool, seat: bool) -> ([String; 4], [String; 4]) {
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
            "Cabinet depth (a subwoofer: its width and depth). The plan draws the cabinet this size, and Auto-place \
             keeps it inside the room"
                .into(),
        ],
    )
}

/// Where the back of a main speaker's cabinet is: (gap to the nearest wall, wall name).
fn cabinet_back_gap(room: RoomDims, seat: Point3, sp: &PlannedSpeaker) -> Option<(f64, &'static str)> {
    if sp.role.is_sub() {
        return None;
    }
    let (dx, dy) = (seat.x - sp.pos.x, seat.y - sp.pos.y);
    let n = dx.hypot(dy);
    if n < 1e-6 {
        return None;
    }
    let d = sp.depth();
    let (bx, by) = (sp.pos.x - dx / n * d, sp.pos.y - dy / n * d);
    if room.is_rectangular() {
        return [(bx, "left"), (room.width - bx, "right"), (by, "front"), (room.length - by, "back")]
            .into_iter()
            .min_by(|a, b| a.0.total_cmp(&b.0));
    }
    let dirs = [(-1.0, 0.0, "left"), (1.0, 0.0, "right"), (0.0, -1.0, "front"), (0.0, 1.0, "back")];
    if !room.contains_xy(bx, by) {
        return Some((0.0, "inner"));
    }
    dirs.into_iter()
        .filter_map(|(ux, uy, fallback)| {
            let (t, seg) = room.ray_hit_wall_2d(bx, by, ux, uy)?;
            let name = if seg.is_inner { "inner" } else { fallback };
            Some((t, name))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

fn build_selection_card(layout: &Layout, analysis: &Analysis, selected: Option<usize>) -> SelectionCard {
    let Some(idx) = selected else {
        return SelectionCard::default();
    };
    let room = layout.room;
    if idx == 0 {
        let s = layout.seat;
        let (side_d, side_name) = if s.x <= room.width - s.x { (s.x, "left") } else { (room.width - s.x, "right") };
        let back_d = (room.length - s.y).max(0.0);
        let pct = (s.y / room.length.max(1e-6) * 100.0).round();
        let seats = match layout.area {
            0 => "One seat".to_string(),
            n => format!(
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
        let detail = format!(
            "{} from the front wall · {} from the {side_name} wall\n{} from the back wall ({pct:.0}% of room length)\n{seats} · faces the {}{ceiling_line}",
            units::len(s.y),
            units::len(side_d),
            units::len(back_d),
            layout.anchor().name()
        );
        return SelectionCard {
            title: "Listening seat".to_string(),
            detail,
            removable: false,
            reference: "Distances are to your ears: the middle seat's head position, where the microphone goes (not the chair back)."
                .to_string(),
            pinned: layout.seat_pinned,
            x: units::field(s.x),
            y: units::field(s.y),
            z: units::field(s.z),
            labels: field_labels(false, true).0,
            tips: field_labels(false, true).1,
            pinnable: true,
            ..SelectionCard::default()
        };
    }
    if let Some(k) = object_index(layout, idx) {
        let o = layout.objects[k];
        let what = match o.kind {
            ObjectKind::Rug => {
                "Speakers and the seat can stand on it. Where it lies under a floor reflection (the round dots) it softens \
                 the mids and treble; the bass doesn't change."
            }
            ObjectKind::Sofa => "The seat can be on it; Auto-place keeps the speakers off it.",
            _ => "Auto-place keeps the speakers and the seat off it.",
        };
        let size = if o.kind.has_height() {
            format!("{} × {} × {} high", units::len(o.w), units::len(o.d), units::len(o.height()))
        } else {
            format!("{} × {}", units::len(o.w), units::len(o.d))
        };
        let soaks = acoustics::object_absorption(&o)
            .map(|a| 0.5 * (a[2] + a[3]))
            .filter(|a| *a > 0.05)
            .map(|a| {
                let area = if units::imperial() { format!("{:.0} sq ft", a * 10.764) } else { format!("{a:.1} m²") };
                format!("\nAbsorbs as much of the mids as {area} of open window.")
            })
            .unwrap_or_default();
        return SelectionCard {
            title: o.kind.name().to_string(),
            detail: format!(
                "{size} · {} from the left wall, {} from the front wall\n{what}{soaks}",
                units::len(o.x),
                units::len(o.y)
            ),
            removable: true,
            reference: "Distances are to its left and front edges.".to_string(),
            x: units::field(o.x),
            y: units::field(o.y),
            z: units::field(o.w),
            depth: units::field(o.d),
            labels: ["LEFT EDGE".into(), "FRONT EDGE".into(), "WIDTH".into(), "DEPTH".into()],
            tips: [
                "Distance from the left wall to its left edge (Enter to apply)".into(),
                "Distance from the front wall to its front edge (Enter to apply)".into(),
                "Its size across the room, left to right".into(),
                "Its size along the room, front to back".into(),
            ],
            height: if o.kind.has_height() { units::field(o.height()) } else { String::new() },
            ..SelectionCard::default()
        };
    }
    let sp_idx = idx - 1;
    let Some(sp) = layout.speakers.get(sp_idx) else {
        return SelectionCard::default();
    };
    let title = speaker_name(&layout.speakers, sp_idx);
    let (side_d, side_name) =
        if sp.pos.x <= room.width - sp.pos.x { (sp.pos.x, "left") } else { (room.width - sp.pos.x, "right") };
    let dist_seat = sp.pos.dist(&layout.seat);
    let mut lines = vec![
        format!("{} from the front wall · {} from the {side_name} wall", units::len(sp.pos.y), units::len(side_d)),
        format!("{} to your ears", units::len(dist_seat)),
    ];
    if let Some((gap, wall)) = cabinet_back_gap(room, layout.seat, sp) {
        lines.push(format!("Back of the cabinet ≈ {} from the {wall} wall", units::len(gap.max(0.0))));
    }
    if !room.is_flat() {
        lines.push(format!("Ceiling above: {}", units::len(room.ceiling_height_at(sp.pos.x, sp.pos.y))));
    }
    if let Some(b) = analysis.boundaries.iter().find(|b| b.speaker == sp_idx) {
        let floor = if sp.bass_z() > room.ceiling_clearance(sp.bass_pos()) { "ceiling" } else { "floor" };
        lines.push(format!(
            "Boundary dip {:.0} dB at {:.0} Hz ({} wall {}, {} wall {}, {floor} {}) · floor bounce ≈ {:.0} Hz",
            b.dip_db,
            b.dip_hz,
            wall_name(b.end.0),
            units::len(b.end.1),
            wall_name(b.side.0),
            units::len(b.side.1),
            units::len(b.floor_m),
            b.floor_hz
        ));
    }
    let reference = if sp.role.is_sub() {
        "Distances are to the centre of the subwoofer; height is the driver's centre.".to_string()
    } else if sp.is_tower() {
        "Distances are to the middle of the front panel (the baffle); height is the tweeter's. The bass comes from \
         the woofers lower down."
            .to_string()
    } else {
        "Distances are to the middle of the front panel (the baffle, where the drivers are); height is the tweeter's."
            .to_string()
    };
    SelectionCard {
        title,
        detail: lines.join("\n"),
        removable: true,
        reference,
        pinned: sp.pinned,
        x: units::field(sp.pos.x),
        y: units::field(sp.pos.y),
        z: units::field(sp.pos.z),
        depth: units::field(sp.depth()),
        kind_editable: !sp.role.is_sub(),
        tower: sp.is_tower(),
        woofer: if sp.is_tower() { units::field(sp.bass_z()) } else { String::new() },
        labels: field_labels(true, false).0,
        tips: field_labels(true, false).1,
        pinnable: true,
        height: String::new(),
    }
}

#[derive(Clone, Copy, Debug)]
enum MarkerAction {
    None,
    MoveItem {
        item_idx: usize,
        x: f64,
        y: f64,
    },
    /// Put a panel over this reflection point, or take away the one covering it.
    TogglePanel {
        wall: Wall,
        coord: Option<f64>,
        x: f64,
        y: f64,
    },
}

/// Find the best cell within `SUGGEST_RADIUS_M` of `(ix, iy)` where the item can really go
/// (`allowed`) if it improves quality by at least `SUGGEST_MIN_GAIN_PTS` score points.
fn find_near_suggestion(
    hm: &Heatmap,
    room: RoomDims,
    ix: f64,
    iy: f64,
    allowed: impl Fn(f64, f64) -> bool,
) -> Option<(f64, f64, i32)> {
    if hm.nx == 0 || hm.ny == 0 || hm.values.len() < hm.nx * hm.ny {
        return None;
    }
    let cur = sample_heatmap_at_m(hm, room.width, room.length, ix, iy).or(hm.current)?;
    if !cur.is_finite() {
        return None;
    }
    let dx_cell = room.width / hm.nx as f64;
    let dy_cell = room.length / hm.ny as f64;
    let mut best: Option<(f64, f64, f64)> = None;
    for j in 0..hm.ny {
        let cy = (j as f64 + 0.5) * dy_cell;
        if (cy - iy).abs() > SUGGEST_RADIUS_M {
            continue;
        }
        let row = j * hm.nx;
        for i in 0..hm.nx {
            let v = hm.values[row + i];
            if !v.is_finite() {
                continue;
            }
            let cx = (i as f64 + 0.5) * dx_cell;
            let dist = (cx - ix).hypot(cy - iy);
            if (0.05..=SUGGEST_RADIUS_M).contains(&dist) && best.is_none_or(|b| v > b.2) && allowed(cx, cy) {
                best = Some((cx, cy, v));
            }
        }
    }
    let (bx, by, bv) = best?;
    let gain = (bv - cur) * 100.0;
    if gain >= SUGGEST_MIN_GAIN_PTS {
        Some((bx, by, gain.round().max(SUGGEST_MIN_GAIN_PTS) as i32))
    } else {
        None
    }
}

fn build_guides_and_markers(
    layout: &Layout,
    analysis: &Analysis,
    selected: Option<usize>,
    show_reflections: bool,
    active_map: Option<&Heatmap>,
) -> (Vec<PlannerGuide>, Vec<PlannerMarker>, Vec<MarkerAction>) {
    let mut guides = Vec::new();
    let mut markers = Vec::new();
    let mut actions = Vec::new();

    // 1. Stereo triangle (guide kind 1): L–R angle, L–seat and R–seat distances.
    let lr_pair = layout
        .speakers
        .iter()
        .enumerate()
        .find(|(_, s)| s.role == Role::Left)
        .zip(layout.speakers.iter().enumerate().find(|(_, s)| s.role == Role::Right));
    if let Some(((li, l), (ri, r))) = lr_pair {
        let good = analysis.scores.image.is_some_and(|v| v >= 80.0);
        let col = if good { color_rgb(QUALITY_HI) } else { color_rgb(QUALITY_MID) };
        let red = color_rgb(QUALITY_LO);
        let l_blocked = analysis.occluded.iter().any(|o| o.speaker == li);
        let r_blocked = analysis.occluded.iter().any(|o| o.speaker == ri);
        let angle_deg = analysis.stereo_angle_deg.unwrap_or_else(|| {
            let a = (l.pos.x - layout.seat.x).atan2(layout.seat.y - l.pos.y);
            let b = (r.pos.x - layout.seat.x).atan2(layout.seat.y - r.pos.y);
            (b - a).abs().to_degrees()
        });
        guides.push(PlannerGuide {
            x1: l.pos.x as f32,
            y1: l.pos.y as f32,
            x2: r.pos.x as f32,
            y2: r.pos.y as f32,
            label: format!("{angle_deg:.0}°").into(),
            kind: 1,
            color: col,
        });
        let l_dist = units::len(l.pos.dist(&layout.seat));
        guides.push(PlannerGuide {
            x1: l.pos.x as f32,
            y1: l.pos.y as f32,
            x2: layout.seat.x as f32,
            y2: layout.seat.y as f32,
            label: if l_blocked { format!("{l_dist} · blocked").into() } else { l_dist.into() },
            kind: 1,
            color: if l_blocked { red } else { col },
        });
        let r_dist = units::len(r.pos.dist(&layout.seat));
        guides.push(PlannerGuide {
            x1: r.pos.x as f32,
            y1: r.pos.y as f32,
            x2: layout.seat.x as f32,
            y2: layout.seat.y as f32,
            label: if r_blocked { format!("{r_dist} · blocked").into() } else { r_dist.into() },
            kind: 1,
            color: if r_blocked { red } else { col },
        });
    }

    // 1b. Non-L/R main speakers blocked by a room wall (L/U cutout or notch).
    for occ in &analysis.occluded {
        if occ.by_object.is_some() {
            continue;
        }
        if lr_pair.is_some_and(|((li, _), (ri, _))| occ.speaker == li || occ.speaker == ri) {
            continue;
        }
        let Some(sp) = layout.speakers.get(occ.speaker) else { continue };
        guides.push(PlannerGuide {
            x1: sp.pos.x as f32,
            y1: sp.pos.y as f32,
            x2: layout.seat.x as f32,
            y2: layout.seat.y as f32,
            label: format!("{} blocked by a wall", sp.role.short()).into(),
            kind: 2,
            color: color_rgb(QUALITY_LO),
        });
    }

    // 2. First-reflection paths (guide kind 2) and wall points (marker kind 0).
    if show_reflections {
        for refl in &analysis.reflections {
            let Some(sp) = layout.speakers.get(refl.speaker) else { continue };
            let col = speaker_color(&layout.speakers, refl.speaker);
            guides.push(PlannerGuide {
                x1: sp.pos.x as f32,
                y1: sp.pos.y as f32,
                x2: refl.x as f32,
                y2: refl.y as f32,
                label: SharedString::default(),
                kind: 2,
                color: col,
            });
            guides.push(PlannerGuide {
                x1: refl.x as f32,
                y1: refl.y as f32,
                x2: layout.seat.x as f32,
                y2: layout.seat.y as f32,
                label: SharedString::default(),
                kind: 2,
                color: col,
            });
            markers.push(PlannerMarker {
                x: refl.x as f32,
                y: refl.y as f32,
                kind: 0,
                label: format!("{} reflection off the {} wall", sp.role.short(), wall_name(refl.wall)).into(),
                color: col,
                treated: refl.treated,
            });
            let panel_coord = if layout.room.is_rectangular() {
                None
            } else {
                layout
                    .room
                    .wall_segments()
                    .into_iter()
                    .filter(|seg| seg.is_inner && seg.contains_xy(refl.x, refl.y, 0.03))
                    .map(|seg| seg.coord())
                    .next()
            };
            actions.push(MarkerAction::TogglePanel { wall: refl.wall, coord: panel_coord, x: refl.x, y: refl.y });
        }
        // Floor reflections, once there is a rug to put under them.
        if layout.objects.iter().any(|o| o.kind == ObjectKind::Rug) {
            for f in &analysis.floor_reflections {
                let Some(sp) = layout.speakers.get(f.speaker) else { continue };
                markers.push(PlannerMarker {
                    x: f.x as f32,
                    y: f.y as f32,
                    kind: 3,
                    label: format!("{} floor reflection", sp.role.short()).into(),
                    color: speaker_color(&layout.speakers, f.speaker),
                    treated: f.on_rug,
                });
                actions.push(MarkerAction::None);
            }
        }
    }

    // 3. Wall-distance guides (kind 0) for the selected item.
    if let Some(idx) = selected {
        let pos = if idx == 0 {
            Some((layout.seat.x, layout.seat.y))
        } else if let Some(k) = object_index(layout, idx) {
            // An object: to its front-left corner (what its fields say).
            layout.objects.get(k).map(|o| (o.x, o.y))
        } else {
            layout.speakers.get(idx - 1).map(|s| (s.pos.x, s.pos.y))
        };
        if let Some((ix, iy)) = pos {
            let wall_col = Color::from_rgb_u8(100, 116, 139);
            let room = layout.room;
            let dl = room.ray_hit_wall_2d(ix, iy, -1.0, 0.0).map_or(ix, |(t, _)| t);
            let dr = room.ray_hit_wall_2d(ix, iy, 1.0, 0.0).map_or((room.width - ix).max(0.0), |(t, _)| t);
            let df = room.ray_hit_wall_2d(ix, iy, 0.0, -1.0).map_or(iy, |(t, _)| t);
            let db = room.ray_hit_wall_2d(ix, iy, 0.0, 1.0).map_or((room.length - iy).max(0.0), |(t, _)| t);
            // Nearest side wall (outer or inner).
            if dl <= dr {
                guides.push(PlannerGuide {
                    x1: (ix - dl) as f32,
                    y1: iy as f32,
                    x2: ix as f32,
                    y2: iy as f32,
                    label: units::len(dl).into(),
                    kind: 0,
                    color: wall_col,
                });
            } else {
                guides.push(PlannerGuide {
                    x1: ix as f32,
                    y1: iy as f32,
                    x2: (ix + dr) as f32,
                    y2: iy as f32,
                    label: units::len(dr).into(),
                    kind: 0,
                    color: wall_col,
                });
            }
            // Front wall (or inner wall ahead).
            guides.push(PlannerGuide {
                x1: ix as f32,
                y1: (iy - df) as f32,
                x2: ix as f32,
                y2: iy as f32,
                label: units::len(df).into(),
                kind: 0,
                color: wall_col,
            });
            // Seat: also back wall (or inner wall behind).
            if idx == 0 {
                guides.push(PlannerGuide {
                    x1: ix as f32,
                    y1: iy as f32,
                    x2: ix as f32,
                    y2: (iy + db) as f32,
                    label: units::len(db).into(),
                    kind: 0,
                    color: wall_col,
                });
            }
        }
    }

    // 4. Suggestion marker (kind 2) + arrow (guide kind 3) and Best spot marker (kind 1).
    if let Some(hm) = active_map {
        let mut suggestion_xy: Option<(f64, f64)> = None;
        let suggest_target = match (selected, hm.kind) {
            (Some(0), MapKind::Seat) => Some((0usize, layout.seat.x, layout.seat.y)),
            (Some(sel), MapKind::Speaker { index, .. }) if sel == index + 1 => {
                layout.speakers.get(index).map(|s| (sel, s.pos.x, s.pos.y))
            }
            _ => None,
        };
        if let Some((item_idx, ix, iy)) = suggest_target {
            let mask = MapMask::new(layout, hm.kind);
            let allowed = |x: f64, y: f64| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0);
            if let Some((sx, sy, pts)) = find_near_suggestion(hm, layout.room, ix, iy, allowed) {
                let green = color_rgb(QUALITY_HI);
                guides.push(PlannerGuide {
                    x1: ix as f32,
                    y1: iy as f32,
                    x2: sx as f32,
                    y2: sy as f32,
                    label: SharedString::default(),
                    kind: 3,
                    color: green,
                });
                markers.push(PlannerMarker {
                    x: sx as f32,
                    y: sy as f32,
                    kind: 2,
                    label: format!("Try here (+{pts})").into(),
                    color: green,
                    treated: false,
                });
                actions.push(MarkerAction::MoveItem { item_idx, x: sx, y: sy });
                suggestion_xy = Some((sx, sy));
            }
        }

        if let Some((bx, by)) = hm.best {
            let best_meta = match hm.kind {
                MapKind::Seat => Some((0usize, "Best seat")),
                MapKind::Speaker { index, .. } if index < layout.speakers.len() => Some((index + 1, "Best spot")),
                _ => None,
            };
            // Avoid overlapping labels if the suggestion sits on top of the global best spot.
            let duplicates_suggestion = suggestion_xy.is_some_and(|(sx, sy)| (bx - sx).hypot(by - sy) < 0.15);
            if let (Some((item_idx, label)), false) = (best_meta, duplicates_suggestion) {
                markers.push(PlannerMarker {
                    x: bx as f32,
                    y: by as f32,
                    kind: 1,
                    label: label.into(),
                    color: color_rgb(QUALITY_HI),
                    treated: false,
                });
                actions.push(MarkerAction::MoveItem { item_idx, x: bx, y: by });
            }
        }
    }

    (guides, markers, actions)
}

// ------------------------------------------------------------------------------------------
// Controller state & scheduling
// ------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct HeatmapJobRequest {
    layout: Layout,
    kind: MapKind,
    cells_per_m: f64,
    is_coarse: bool,
}

struct MoveAnimation {
    start: Layout,
    target: Layout,
    started_at: Instant,
    duration: Duration,
    last_analyze: Instant,
    banner_on_finish: Option<PlannerTip>,
}

struct Controller {
    ui: Weak<AppWindow>,
    layout: Layout,
    analysis: Analysis,
    selected: Option<usize>,
    map_mode: i32,
    map_freq: f64,
    wave_playing: bool,
    mirror_lock: bool,
    show_reflections: bool,
    show_ceiling: bool,
    show_intro: bool,

    items_model: Rc<VecModel<PlannerItem>>,
    marker_actions: Vec<MarkerAction>,
    current_curve: String,
    ghost_curve: String,
    banner_tip: Option<PlannerTip>,

    dragging: Option<usize>,
    drag_start_layout: Option<Layout>,
    resize_start_layout: Option<Layout>,

    undo: UndoStack<Layout>,

    // Heatmap background worker coordination.
    heatmap_gen: u64,
    heatmap_running: bool,
    heatmap_cancel: Arc<AtomicBool>,
    heatmap_pending: Option<HeatmapJobRequest>,
    cached_heatmap: Option<Heatmap>,
    cached_ramp: Option<RampInfo>,
    cached_wave: Option<WaveField>,
    cached_is_coarse: bool,
    last_drag_map_duration: Duration,

    // 3D acoustics background worker: the latest result and the layout it is for, the layout
    // being simulated, and the next one to simulate.
    acoustics: Option<Acoustics>,
    acoustics_for: Option<Layout>,
    ac_running: bool,
    ac_cancel: Arc<AtomicBool>,
    ac_pending: Option<Layout>,

    // Auto-place background worker coordination.
    optimizing: bool,
    opt_gen: u64,
    opt_cancel: Arc<AtomicBool>,

    // Animations & timers (UI-thread owned).
    move_anim: Option<MoveAnimation>,
    move_timer: Timer,
    wave_start: Instant,
    wave_timer: Timer,
    save_timer: Timer,
    save_dirty: bool,
    ghost_timer: Timer,
    freq_timer: Timer,
}

impl Controller {
    fn saved_state(&self) -> SavedPlanner {
        SavedPlanner {
            layout: self.layout.clone(),
            map_mode: self.map_mode,
            map_freq: self.map_freq,
            mirror_lock: self.mirror_lock,
            show_reflections: self.show_reflections,
            show_ceiling: self.show_ceiling,
            area_index: self.layout.area as i32,
            eq_index: self.layout.eq.index(),
            show_intro: self.show_intro,
            map_modes_version: 1,
        }
    }

    fn current_map_kind(&self) -> Option<MapKind> {
        effective_map_kind(&self.layout, self.map_mode, self.selected, self.mirror_lock, self.map_freq)
    }

    fn active_cached_heatmap(&self) -> Option<&Heatmap> {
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

    fn idle_cells_per_m(&self) -> f64 {
        if self.last_drag_map_duration > SLOW_MAP_THRESHOLD {
            DRAG_CELLS_PER_M
        } else {
            IDLE_CELLS_PER_M
        }
    }

    fn cancel_optimize(&mut self) -> bool {
        if self.optimizing {
            self.opt_cancel.store(true, Ordering::Relaxed);
            self.opt_gen = self.opt_gen.wrapping_add(1);
            self.optimizing = false;
            true
        } else {
            false
        }
    }

    fn stop_move_animation(&mut self) {
        self.move_timer.stop();
        self.move_anim = None;
    }

    fn stop_wave_animation(&mut self) {
        self.wave_timer.stop();
    }

    fn run_analyze(&mut self) {
        self.analysis = analyze(&self.layout);
        self.current_curve = curve_path(&self.analysis.curve);
    }

    fn push_undo_step(&mut self, previous: Layout) {
        if previous != self.layout {
            self.undo.push(previous);
        }
    }
}

/// Snapshot of UI updates prepared while `Controller` is borrowed, then applied after the
/// borrow is released so synchronous Slint `changed` handlers can never re-enter a live borrow.
struct UiPatch {
    room: Option<RoomDims>,
    items_update: Option<ItemsUpdate>,
    orientation: Option<Orientation>,
    selected: Option<i32>,
    selection_card: Option<SelectionCard>,
    guides: Option<Vec<PlannerGuide>>,
    markers: Option<Vec<PlannerMarker>>,
    panels: Option<Vec<PlannerPanel>>,
    analysis: Option<AnalysisPatch>,
    ghost_curve: Option<String>,
    history: Option<(bool, bool)>,
    optimizing: Option<bool>,
    legend: Option<LegendPatch>,
    heatmap_image: Option<Image>,
    heatmap_busy: Option<bool>,
    acoustics: Option<AcousticsPatch>,
    acoustics_busy: Option<bool>,
    sync_options: Option<(i32, i32, i32)>,
    sync_map: Option<(i32, f32)>,
    sync_wave: Option<bool>,
    sync_intro: Option<bool>,
}

enum ItemsUpdate {
    InPlace { model: Rc<VecModel<PlannerItem>>, rows: Vec<PlannerItem> },
    Replace(Rc<VecModel<PlannerItem>>),
}

struct AnalysisPatch {
    overall: f32,
    verdict: &'static str,
    scores: Vec<PlannerScore>,
    tips: Vec<PlannerTip>,
    modes: Vec<PlannerMode>,
    curve_commands: String,
    curve_caption: String,
}

struct LegendPatch {
    caption: String,
    lo_label: Option<String>,
    hi_label: Option<String>,
    lo_color: Color,
    mid_color: Color,
    hi_color: Color,
}

impl UiPatch {
    fn empty() -> Self {
        Self {
            room: None,
            items_update: None,
            orientation: None,
            selected: None,
            selection_card: None,
            guides: None,
            markers: None,
            panels: None,
            analysis: None,
            ghost_curve: None,
            history: None,
            optimizing: None,
            legend: None,
            heatmap_image: None,
            heatmap_busy: None,
            acoustics: None,
            acoustics_busy: None,
            sync_options: None,
            sync_map: None,
            sync_wave: None,
            sync_intro: None,
        }
    }

    fn apply(self, ui: &AppWindow) {
        let p = ui.global::<Planner>();
        if let Some(r) = self.room {
            let (ckind, cdir, chigh) = ceiling_ui_state(r);
            let (crun, cflat_frac, cflat_label) = ceiling_run_state(r);
            let (skind, sorient, cw, cl, coff) = shape_ui_state(r);
            let (area_label, shape_hint) = shape_area_and_hint(r);
            p.set_room_w(r.width as f32);
            p.set_room_l(r.length as f32);
            p.set_room_h(r.height as f32);
            p.set_room_h_high(chigh as f32);
            p.set_ceiling_kind(ckind);
            p.set_ceiling_dir(cdir);
            p.set_ceiling_run(crun as f32);
            p.set_ceiling_run_text(if ckind == 3 { units::field(crun).into() } else { SharedString::default() });
            p.set_ceiling_flat_frac(cflat_frac);
            p.set_ceiling_flat_label(cflat_label.into());
            p.set_shape_kind(skind);
            p.set_shape_orient(sorient);
            p.set_cut_w(cw as f32);
            p.set_cut_l(cl as f32);
            p.set_cut_offset(coff as f32);
            p.set_cut_w_text(if skind != 0 { units::field(cw).into() } else { SharedString::default() });
            p.set_cut_l_text(if skind != 0 { units::field(cl).into() } else { SharedString::default() });
            p.set_shape_area_label(area_label.into());
            p.set_shape_hint(shape_hint.into());
            if let Some([x0, y0, x1, y1]) = r.cutout_rect() {
                p.set_has_cutout(true);
                p.set_cut_x0(x0 as f32);
                p.set_cut_y0(y0 as f32);
                p.set_cut_x1(x1 as f32);
                p.set_cut_y1(y1 as f32);
            } else {
                p.set_has_cutout(false);
                p.set_cut_x0(0.0);
                p.set_cut_y0(0.0);
                p.set_cut_x1(0.0);
                p.set_cut_y1(0.0);
            }
            p.set_room_w_text(units::field(r.width).into());
            p.set_room_l_text(units::field(r.length).into());
            p.set_room_h_text(units::field(r.height).into());
            p.set_room_h_high_text(units::field(chigh).into());
            let angle_deg = r.slope_angle_deg();
            let desc = ceiling_descriptions(r);
            p.set_ceiling_angle_deg(angle_deg as f32);
            p.set_ceiling_angle_text(format!("{angle_deg:.1}").into());
            p.set_ceiling_pitch_tip(desc.pitch_tip.into());
            p.set_ceiling_low_wall_tip(desc.low_wall_tip.into());
            p.set_ceiling_high_wall_tip(desc.high_wall_tip.into());
            p.set_ceiling_span_label(desc.span_label.into());
            p.set_ceiling_measure_hint(desc.measure_hint.into());
            p.set_ceiling_low_zone_frac(ceiling_low_zone_frac(r));
            p.set_ceiling_contours(ModelRc::new(VecModel::from(build_ceiling_contours(r))));
            if r.is_flat() {
                p.set_ceiling_low_label("".into());
                p.set_ceiling_high_label("".into());
                p.set_ceiling_angle_label("".into());
            } else {
                p.set_ceiling_low_label(units::len(r.min_height()).into());
                p.set_ceiling_high_label(units::len(r.max_height()).into());
                p.set_ceiling_angle_label(format!("{angle_deg:.1}°").into());
            }
            p.set_room_summary(room_summary(r).into());
        }
        if let Some(upd) = self.items_update {
            match upd {
                ItemsUpdate::InPlace { model, rows } => {
                    for (i, row) in rows.into_iter().enumerate() {
                        model.set_row_data(i, row);
                    }
                }
                ItemsUpdate::Replace(model) => {
                    p.set_items(ModelRc::from(model));
                }
            }
        }
        if let Some(o) = self.orientation {
            p.set_axis_x1(o.axis.0);
            p.set_axis_y1(o.axis.1);
            p.set_axis_x2(o.axis.2);
            p.set_axis_y2(o.axis.3);
            p.set_facing_anchor(o.anchor.index() as i32);
            p.set_facing_label(o.label.into());
        }
        if let Some(sel) = self.selected {
            p.set_selected(sel);
        }
        if let Some(card) = self.selection_card {
            p.set_selected_title(card.title.into());
            p.set_selected_detail(card.detail.into());
            p.set_selected_removable(card.removable);
            p.set_selected_reference(card.reference.into());
            p.set_selected_pinned(card.pinned);
            p.set_selected_x(card.x.into());
            p.set_selected_y(card.y.into());
            p.set_selected_z(card.z.into());
            p.set_selected_depth(card.depth.into());
            p.set_selected_kind_editable(card.kind_editable);
            p.set_selected_kind_index(i32::from(card.tower));
            p.set_selected_woofer(card.woofer.into());
            p.set_selected_height(card.height.into());
            let strings = |v: [String; 4]| ModelRc::new(VecModel::from(v.map(SharedString::from).to_vec()));
            p.set_selected_field_labels(strings(card.labels));
            p.set_selected_field_tips(strings(card.tips));
            p.set_selected_pinnable(card.pinnable);
        }
        if let Some(panels) = self.panels {
            p.set_panels(ModelRc::new(VecModel::from(panels)));
        }
        if let Some(guides) = self.guides {
            p.set_guides(ModelRc::new(VecModel::from(guides)));
        }
        if let Some(markers) = self.markers {
            p.set_markers(ModelRc::new(VecModel::from(markers)));
        }
        if let Some(a) = self.analysis {
            p.set_overall(a.overall);
            p.set_verdict(a.verdict.into());
            p.set_scores(ModelRc::new(VecModel::from(a.scores)));
            p.set_tips(ModelRc::new(VecModel::from(a.tips)));
            p.set_modes(ModelRc::new(VecModel::from(a.modes)));
            p.set_curve_commands(a.curve_commands.into());
            p.set_curve_caption(a.curve_caption.into());
        }
        if let Some(g) = self.ghost_curve {
            p.set_curve_ghost_commands(g.into());
        }
        if let Some((can_u, can_r)) = self.history {
            p.set_can_undo(can_u);
            p.set_can_redo(can_r);
        }
        if let Some(opt) = self.optimizing {
            p.set_optimizing(opt);
        }
        if let Some(leg) = self.legend {
            p.set_map_caption(leg.caption.into());
            if let Some(lo) = leg.lo_label {
                p.set_map_lo_label(lo.into());
            }
            if let Some(hi) = leg.hi_label {
                p.set_map_hi_label(hi.into());
            }
            p.set_map_lo_color(leg.lo_color);
            p.set_map_mid_color(leg.mid_color);
            p.set_map_hi_color(leg.hi_color);
        }
        if let Some(img) = self.heatmap_image {
            p.set_heatmap(img);
        }
        if let Some(busy) = self.heatmap_busy {
            p.set_heatmap_busy(busy);
        }
        if let Some(a) = self.acoustics {
            p.set_acoustics_empty(a.empty);
            p.set_acoustics_headline(a.headline.into());
            p.set_acoustics_verdict(a.verdict);
            p.set_acoustics_target(a.target.into());
            p.set_bands(ModelRc::new(VecModel::from(a.bands)));
            p.set_rt_scale(a.rt_scale);
            p.set_rt_target_lo(a.target_lo);
            p.set_rt_target_hi(a.target_hi);
            p.set_clarity_text(a.clarity.into());
            p.set_echo_commands(a.echo.into());
            p.set_reflections(ModelRc::new(VecModel::from(a.reflections)));
            p.set_acoustic_tips(ModelRc::new(VecModel::from(a.tips)));
            p.set_acoustics_note(a.note.into());
        }
        if let Some(busy) = self.acoustics_busy {
            p.set_acoustics_busy(busy);
        }
        if let Some((area, eq, live)) = self.sync_options {
            p.set_area_index(area);
            p.set_eq_index(eq);
            p.set_liveliness_index(live);
        }
        if let Some((mode, freq)) = self.sync_map {
            p.set_map_mode(mode);
            p.set_map_freq(freq);
        }
        if let Some(w) = self.sync_wave {
            p.set_wave_playing(w);
        }
        if let Some(intro) = self.sync_intro {
            p.set_show_intro(intro);
        }
    }
}

fn prepare_items_update(c: &mut Controller) -> ItemsUpdate {
    let rows = build_items(&c.layout, c.selected);
    if rows.len() == c.items_model.row_count() {
        ItemsUpdate::InPlace { model: c.items_model.clone(), rows }
    } else {
        let model = Rc::new(VecModel::from(rows));
        c.items_model = model.clone();
        ItemsUpdate::Replace(model)
    }
}

/// Where the room modes stop ruling, Hz: from the 3D simulation's reverb time at that frequency
/// once it has run for this room, else from the bass model's *Room sound* setting. One number,
/// so the bass curve and the acoustics card agree.
fn transition_hz(c: &Controller) -> f64 {
    match (&c.acoustics, &c.acoustics_for) {
        (Some(a), Some(l)) if l.room == c.layout.room && a.schroeder_hz.is_finite() => a.schroeder_hz,
        _ => c.analysis.schroeder_hz,
    }
}

fn prepare_analysis_patch(c: &Controller) -> AnalysisPatch {
    let overall = c.analysis.scores.overall.clamp(0.0, 100.0);
    AnalysisPatch {
        overall: overall as f32,
        verdict: verdict_text(overall),
        scores: build_scores(&c.layout, &c.analysis),
        tips: build_tips(&c.analysis, c.banner_tip.as_ref()),
        modes: build_modes(&c.analysis),
        curve_commands: c.current_curve.clone(),
        curve_caption: format!(
            "±{:.1} dB at the seat · Schroeder ≈ {:.0} Hz",
            c.analysis.scores.rough_db,
            transition_hz(c)
        ),
    }
}

fn prepare_guides_and_markers(c: &mut Controller) -> (Vec<PlannerGuide>, Vec<PlannerMarker>) {
    let active = c.active_cached_heatmap().cloned();
    let (mut guides, mut markers, mut actions) =
        build_guides_and_markers(&c.layout, &c.analysis, c.selected, c.show_reflections, active.as_ref());
    // The simulation's shadows and furniture reflections, once it is up to date (not mid-drag).
    if c.show_reflections && c.acoustics_for.as_ref() == Some(&c.layout) {
        if let Some(a) = &c.acoustics {
            let (g, m) = build_acoustic_guides(&c.layout, a);
            let red = color_rgb(QUALITY_LO);
            // Skip duplicate red shadow lines on segments already marked blocked by the stereo triangle.
            for guide in g {
                let dup_blocked = guide.color == red
                    && guides.iter().any(|ex| {
                        ex.color == red
                            && (ex.x1 - guide.x1).abs() < 1e-3
                            && (ex.y1 - guide.y1).abs() < 1e-3
                            && (ex.x2 - guide.x2).abs() < 1e-3
                            && (ex.y2 - guide.y2).abs() < 1e-3
                    });
                if !dup_blocked {
                    guides.push(guide);
                }
            }
            actions.extend(m.iter().map(|_| MarkerAction::None));
            markers.extend(m);
        }
    }
    c.marker_actions = actions;
    (guides, markers)
}

/// Furniture reflections strong enough to hear (paths and points) and direct sound blocked by
/// furniture (a red line), from the 3D simulation.
fn build_acoustic_guides(layout: &Layout, a: &Acoustics) -> (Vec<PlannerGuide>, Vec<PlannerMarker>) {
    let mut guides = Vec::new();
    let mut markers = Vec::new();
    let seat = layout.seat;
    for s in &a.speakers {
        let Some(sp) = layout.speakers.get(s.speaker) else { continue };
        if let Some(&k) = s.blocked_by.first() {
            let name = layout.objects.get(k).map_or("furniture", |o| o.kind.name()).to_lowercase();
            guides.push(PlannerGuide {
                x1: sp.pos.x as f32,
                y1: sp.pos.y as f32,
                x2: seat.x as f32,
                y2: seat.y as f32,
                label: format!("{} blocked by the {name}", sp.role.short()).into(),
                kind: 2,
                color: color_rgb(QUALITY_LO),
            });
        }
        let col = speaker_color(&layout.speakers, s.speaker);
        for r in s.reflections.iter().filter(|r| matches!(r.surface, Surface::Object { .. }) && r.level_db[4] > -10.0) {
            for (x1, y1, x2, y2) in [(sp.pos.x, sp.pos.y, r.point.x, r.point.y), (r.point.x, r.point.y, seat.x, seat.y)]
            {
                guides.push(PlannerGuide {
                    x1: x1 as f32,
                    y1: y1 as f32,
                    x2: x2 as f32,
                    y2: y2 as f32,
                    label: SharedString::default(),
                    kind: 2,
                    color: col,
                });
            }
            markers.push(PlannerMarker {
                x: r.point.x as f32,
                y: r.point.y as f32,
                kind: 3,
                label: format!(
                    "{} reflection off the {}, {:.1} ms late, {} dB",
                    sp.role.short(),
                    acoustics::describe_surface(layout, r),
                    r.delay_ms,
                    signed_db(r.level_db[4])
                )
                .into(),
                color: col,
                treated: r.level_db[4] < -6.0,
            });
        }
    }
    (guides, markers)
}

/// "+3" / "−4" (a real minus sign).
fn signed_db(v: f64) -> String {
    let r = v.round();
    if r < 0.0 {
        format!("−{:.0}", -r)
    } else {
        format!("+{r:.0}")
    }
}

/// What the acoustics card shows.
struct AcousticsPatch {
    empty: bool,
    headline: String,
    verdict: i32,
    target: String,
    bands: Vec<PlannerBand>,
    rt_scale: f32,
    target_lo: f32,
    target_hi: f32,
    clarity: String,
    echo: String,
    reflections: Vec<PlannerReflection>,
    tips: Vec<PlannerTip>,
    note: String,
}

fn tip_kind_index(k: TipKind) -> i32 {
    match k {
        TipKind::Info => 0,
        TipKind::Good => 1,
        TipKind::Warn => 2,
    }
}

fn build_acoustics_patch(layout: &Layout, a: &Acoustics) -> AcousticsPatch {
    let rt = a.rt_mid();
    let (lo, hi) = acoustics::rt_target(a.volume_m3);
    let (verdict, word) = if rt > hi {
        (2, "Lively")
    } else if rt < lo {
        (0, "Quite dead")
    } else {
        (1, "Balanced")
    };
    let bands = (0..NB)
        .map(|b| {
            // Bass is allowed to linger a little longer than the mids.
            let top = if b < 2 { 1.5 * hi } else { hi };
            let v = a.rt60[b];
            PlannerBand {
                label: BAND_LABELS[b].into(),
                rt: v as f32,
                text: format!("{v:.2}").into(),
                verdict: if v > top {
                    2
                } else if v < 0.8 * lo {
                    0
                } else {
                    1
                },
            }
        })
        .collect();
    let top = a.rt60.iter().copied().fold(hi * 1.25, f64::max) * 1.08;
    let mid = |v: &[f64; NB]| 0.5 * (v[2] + v[3]);
    let echo = a.echogram.iter().enumerate().fold(String::new(), |mut out, (i, db)| {
        if *db > -59.5 {
            let x = 1000.0 * (i as f64 + 0.5) / acoustics::ECHO_MS as f64;
            let _ = write!(out, "M {x:.1} 300 L {x:.1} {:.1} ", (-5.0 * db).clamp(0.0, 300.0));
        }
        out
    });
    let mut refl: Vec<(usize, &acoustics::EarlyReflection)> =
        a.speakers.iter().flat_map(|s| s.reflections.iter().map(move |r| (s.speaker, r))).collect();
    refl.sort_by(|x, y| y.1.level_db[4].total_cmp(&x.1.level_db[4]));
    let reflections = refl
        .into_iter()
        .take(5)
        .filter_map(|(idx, r)| {
            let sp = layout.speakers.get(idx)?;
            let mut text = acoustics::describe_surface(layout, r);
            if let Some(f) = text.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            Some(PlannerReflection {
                text: text.into(),
                speaker: sp.role.short().into(),
                color: speaker_color(&layout.speakers, idx),
                delay: format!("{:.1} ms after the direct sound", r.delay_ms).into(),
                level: format!("{} dB", signed_db(r.level_db[4])).into(),
                strength: ((r.level_db[4] + 20.0) / 20.0).clamp(0.0, 1.0) as f32,
                furniture: matches!(r.surface, Surface::Object { .. }),
            })
        })
        .collect();
    let room_sound = match Liveliness::nearest(layout.rt60_s) {
        Liveliness::Bare => "bare",
        Liveliness::Furnished => "furnished",
        Liveliness::Treated => "treated",
    };
    AcousticsPatch {
        empty: a.speakers.is_empty(),
        headline: format!("{word} · {rt:.2} s"),
        verdict,
        target: format!("RT60 in the mids · target {lo:.2}–{hi:.2} s"),
        bands,
        rt_scale: ((top * 10.0).ceil() / 10.0) as f32,
        target_lo: lo as f32,
        target_hi: hi as f32,
        clarity: format!(
            "C50 {} dB · C80 {} dB · D/R {} dB (mids, at the seat)",
            signed_db(mid(&a.c50)),
            signed_db(mid(&a.c80)),
            signed_db(mid(&a.dr_db))
        ),
        echo,
        reflections,
        tips: a
            .tips
            .iter()
            .map(|t| PlannerTip {
                kind: tip_kind_index(t.kind),
                text: t.text.clone().into(),
                detail: t.detail.clone().into(),
            })
            .collect(),
        note: format!(
            "Valid above ≈ {:.0} Hz (Schroeder frequency). Room sound \"{room_sound}\" covers what isn't drawn.",
            a.schroeder_hz
        ),
    }
}

fn prepare_legend_patch(c: &Controller, ramp: Option<RampInfo>) -> LegendPatch {
    let kind = c.current_map_kind();
    match kind {
        None => LegendPatch {
            caption: if c.map_mode == 1 && c.layout.speakers.is_empty() {
                "Add a speaker to see its placement map".to_string()
            } else if c.map_mode == MAP_CLARITY {
                "Add a speaker to see where it sounds clear".to_string()
            } else {
                String::new()
            },
            lo_label: Some(String::new()),
            hi_label: Some(String::new()),
            lo_color: color_rgb(QUALITY_LO),
            mid_color: color_rgb(QUALITY_MID),
            hi_color: color_rgb(QUALITY_HI),
        },
        Some(MapKind::Frequency { .. }) => LegendPatch {
            caption: map_caption(kind, &c.layout),
            lo_label: Some("−12 dB".to_string()),
            hi_label: Some("+12 dB".to_string()),
            lo_color: color_rgb(FREQ_LO),
            mid_color: Color::from_argb_u8(24, 148, 163, 184),
            hi_color: color_rgb(FREQ_HI),
        },
        Some(MapKind::Clarity) => {
            let (lo_label, hi_label) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    Some(format!("{} dB", signed_db(clarity_db(r.lo)))),
                    Some(format!("{} dB", signed_db(clarity_db(r.hi)))),
                ),
                None => (None, None),
            };
            LegendPatch {
                caption: map_caption(kind, &c.layout),
                lo_label,
                hi_label,
                lo_color: color_rgb(QUALITY_LO),
                mid_color: color_rgb(QUALITY_MID),
                hi_color: color_rgb(QUALITY_HI),
            }
        }
        Some(MapKind::Seat | MapKind::Speaker { .. }) => {
            let (lo_label, hi_label) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    Some(format!("{:.0}", (r.lo * 100.0).clamp(0.0, 100.0))),
                    Some(format!("{:.0}", (r.hi * 100.0).clamp(0.0, 100.0))),
                ),
                None => (None, None),
            };
            LegendPatch {
                caption: map_caption(kind, &c.layout),
                lo_label,
                hi_label,
                lo_color: color_rgb(QUALITY_LO),
                mid_color: color_rgb(QUALITY_MID),
                hi_color: color_rgb(QUALITY_HI),
            }
        }
    }
}

fn build_panels(layout: &Layout) -> Vec<PlannerPanel> {
    layout
        .panels
        .iter()
        .map(|p| {
            let ((x1, y1), (x2, y2)) = p.ends(layout.room);
            PlannerPanel { x1: x1 as f32, y1: y1 as f32, x2: x2 as f32, y2: y2 as f32 }
        })
        .collect()
}

fn prepare_full_patch(c: &mut Controller, include_room: bool) -> UiPatch {
    let mut patch = UiPatch::empty();
    if include_room {
        patch.room = Some(c.layout.room);
    }
    patch.items_update = Some(prepare_items_update(c));
    patch.orientation = Some(orientation_of(&c.layout));
    patch.selected = Some(c.selected.map_or(-1, |i| i as i32));
    patch.selection_card = Some(build_selection_card(&c.layout, &c.analysis, c.selected));
    let (guides, markers) = prepare_guides_and_markers(c);
    patch.guides = Some(guides);
    patch.markers = Some(markers);
    patch.panels = Some(build_panels(&c.layout));
    patch.analysis = Some(prepare_analysis_patch(c));
    patch.ghost_curve = Some(c.ghost_curve.clone());
    patch.history = Some((c.undo.can_undo(), c.undo.can_redo()));
    patch.legend = Some(prepare_legend_patch(c, c.cached_ramp));
    patch
}

// ------------------------------------------------------------------------------------------
// Timers & background workers
// ------------------------------------------------------------------------------------------

fn schedule_save(ctrl: &Rc<RefCell<Controller>>) {
    let weak = Rc::downgrade(ctrl);
    let mut c = ctrl.borrow_mut();
    c.save_dirty = true;
    c.save_timer.start(TimerMode::SingleShot, Duration::from_millis(SAVE_DEBOUNCE_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let snapshot = {
            let mut c = ctrl.borrow_mut();
            if !c.save_dirty {
                return;
            }
            c.save_dirty = false;
            c.saved_state()
        };
        snapshot.save();
    });
}

fn schedule_ghost_clear(ctrl: &Rc<RefCell<Controller>>, delay_ms: u64) {
    let weak = Rc::downgrade(ctrl);
    let c = ctrl.borrow();
    c.ghost_timer.start(TimerMode::SingleShot, Duration::from_millis(delay_ms), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let ui = {
            let mut c = ctrl.borrow_mut();
            if c.dragging.is_some() || c.resize_start_layout.is_some() || c.move_anim.is_some() {
                return;
            }
            c.ghost_curve.clear();
            c.ui.upgrade()
        };
        if let Some(ui) = ui {
            ui.global::<Planner>().set_curve_ghost_commands(SharedString::default());
        }
    });
}

fn start_wave_timer(ctrl: &Rc<RefCell<Controller>>) {
    let weak = Rc::downgrade(ctrl);
    let mut c = ctrl.borrow_mut();
    c.wave_start = Instant::now();
    c.wave_timer.start(TimerMode::Repeated, Duration::from_millis(WAVE_FRAME_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let (ui, field, elapsed) = {
            let c = ctrl.borrow();
            if !c.wave_playing || c.map_mode != 2 {
                c.wave_timer.stop();
                return;
            }
            let Some(field) = c.cached_wave.clone() else { return };
            (c.ui.upgrade(), field, c.wave_start.elapsed().as_secs_f64())
        };
        if let Some(ui) = ui {
            let buf = render_wave_frame(&field, elapsed, ui.get_is_dark());
            ui.global::<Planner>().set_heatmap(Image::from_rgba8(buf));
        }
    });
}

/// Request a heatmap recompute.
/// - `force_cancel = true`: immediately cancels any running job and bumps generation (discrete
///   changes: release, mode change, preset, undo/redo, speaker switch).
/// - `force_cancel = false`: throttled live mode while dragging/scrubbing (keeps the in-flight
///   drag job alive so live frames publish, queuing only the newest state as pending).
fn request_heatmap(ctrl: &Rc<RefCell<Controller>>, is_coarse: bool, force_cancel: bool) {
    let (ui_weak, dark, launch, patch) = {
        let mut c = ctrl.borrow_mut();
        match c.current_map_kind() {
            None => {
                // Map is Off (or Speaker map with no speakers).
                c.heatmap_cancel.store(true, Ordering::Relaxed);
                c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                c.heatmap_pending = None;
                c.cached_heatmap = None;
                c.cached_ramp = None;
                c.cached_wave = None;
                c.stop_wave_animation();
                let mut patch = UiPatch::empty();
                patch.heatmap_image = Some(empty_image());
                patch.heatmap_busy = Some(false);
                patch.legend = Some(prepare_legend_patch(&c, None));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                (c.ui.clone(), false, None, Some(patch))
            }
            Some(kind) => {
                let cells_per_m = if is_coarse { DRAG_CELLS_PER_M } else { c.idle_cells_per_m() };
                let req = HeatmapJobRequest { layout: c.layout.clone(), kind, cells_per_m, is_coarse };
                let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());

                if c.heatmap_running {
                    if force_cancel {
                        c.heatmap_cancel.store(true, Ordering::Relaxed);
                        c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                    }
                    c.heatmap_pending = Some(req);
                    let mut patch = UiPatch::empty();
                    patch.heatmap_busy = Some(true);
                    patch.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.clone(), dark, None, Some(patch))
                } else {
                    c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                    let generation = c.heatmap_gen;
                    let cancel = Arc::new(AtomicBool::new(false));
                    c.heatmap_cancel = cancel.clone();
                    c.heatmap_running = true;
                    c.heatmap_pending = None;
                    let mut patch = UiPatch::empty();
                    patch.heatmap_busy = Some(true);
                    patch.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.clone(), dark, Some((req, generation, cancel)), Some(patch))
                }
            }
        }
    };

    if let (Some(ui), Some(patch)) = (ui_weak.upgrade(), patch) {
        patch.apply(&ui);
    }
    if let Some((req, generation, cancel)) = launch {
        spawn_heatmap_thread(ui_weak, req, generation, cancel, dark);
    }
    // Every change of the layout comes through here.
    request_acoustics(ctrl);
}

fn spawn_heatmap_thread(
    ui_weak: Weak<AppWindow>,
    req: HeatmapJobRequest,
    generation: u64,
    cancel: Arc<AtomicBool>,
    dark: bool,
) {
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let res = heatmap(&req.layout, req.kind, req.cells_per_m, &cancel);
        let elapsed = t0.elapsed();
        let rendered = res.map(|hm| {
            let img = render_heatmap(&hm, dark);
            (hm, img)
        });
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            with_active(|ctrl| {
                on_heatmap_finished(&ui, &ctrl, generation, req.is_coarse, elapsed, rendered);
            });
        });
    });
}

fn on_heatmap_finished(
    ui: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    generation: u64,
    was_coarse: bool,
    elapsed: Duration,
    result: Option<(Heatmap, RenderedHeatmap)>,
) {
    let dark = ui.get_is_dark();
    let (patch, next_launch, start_wave) = {
        let mut c = ctrl.borrow_mut();
        c.heatmap_running = false;
        if was_coarse && result.is_some() {
            c.last_drag_map_duration = elapsed;
        }

        let mut patch = UiPatch::empty();
        let mut start_wave = false;

        // Publish only if this job's generation is still current (never show stale maps).
        if generation == c.heatmap_gen {
            if let Some((hm, rendered)) = result {
                let is_freq = matches!(hm.kind, MapKind::Frequency { .. });
                c.cached_ramp = Some(rendered.ramp);
                c.cached_wave = rendered.wave.clone();
                c.cached_is_coarse = was_coarse;
                c.cached_heatmap = Some(hm);

                if is_freq && c.wave_playing && c.map_mode == 2 {
                    if let Some(field) = &c.cached_wave {
                        let buf = render_wave_frame(field, c.wave_start.elapsed().as_secs_f64(), dark);
                        patch.heatmap_image = Some(Image::from_rgba8(buf));
                    } else {
                        patch.heatmap_image = Some(Image::from_rgba8(rendered.buffer));
                    }
                    start_wave = true;
                } else {
                    patch.heatmap_image = Some(Image::from_rgba8(rendered.buffer));
                }

                patch.legend = Some(prepare_legend_patch(&c, c.cached_ramp));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
            }
        }

        // Launch any pending request (at most one job in flight at a time).
        let next_launch = if let Some(req) = c.heatmap_pending.take() {
            c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
            let next_gen = c.heatmap_gen;
            let cancel = Arc::new(AtomicBool::new(false));
            c.heatmap_cancel = cancel.clone();
            c.heatmap_running = true;
            patch.heatmap_busy = Some(true);
            Some((req, next_gen, cancel))
        } else {
            patch.heatmap_busy = Some(false);
            None
        };

        (patch, next_launch, start_wave)
    };

    patch.apply(ui);
    if start_wave {
        let should_start = {
            let c = ctrl.borrow();
            c.wave_playing && c.map_mode == 2 && !c.wave_timer.running()
        };
        if should_start {
            start_wave_timer(ctrl);
        }
    }
    if let Some((req, next_gen, cancel)) = next_launch {
        spawn_heatmap_thread(ui.as_weak(), req, next_gen, cancel, dark);
    }
}

/// Simulate the room acoustics of the current layout in the background, unless that result is
/// already there. At most one job runs; a newer layout cancels it and waits its turn.
fn request_acoustics(ctrl: &Rc<RefCell<Controller>>) {
    let (ui_weak, launch, busy) = {
        let mut c = ctrl.borrow_mut();
        if c.acoustics_for.as_ref() == Some(&c.layout) {
            if c.ac_running {
                c.ac_cancel.store(true, Ordering::Relaxed);
            }
            c.ac_pending = None;
            return;
        }
        if c.ac_running {
            c.ac_cancel.store(true, Ordering::Relaxed);
            c.ac_pending = Some(c.layout.clone());
            (c.ui.clone(), None, true)
        } else {
            let cancel = Arc::new(AtomicBool::new(false));
            c.ac_cancel = cancel.clone();
            c.ac_running = true;
            c.ac_pending = None;
            (c.ui.clone(), Some((c.layout.clone(), cancel)), true)
        }
    };
    if let Some(ui) = ui_weak.upgrade() {
        let mut patch = UiPatch::empty();
        patch.acoustics_busy = Some(busy);
        patch.apply(&ui);
    }
    if let Some((layout, cancel)) = launch {
        spawn_acoustics_thread(ui_weak, layout, cancel);
    }
}

fn spawn_acoustics_thread(ui_weak: Weak<AppWindow>, layout: Layout, cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let result = acoustics::simulate(&layout, &SimOptions::default(), &cancel);
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            with_active(|ctrl| on_acoustics_finished(&ui, &ctrl, layout, result));
        });
    });
}

fn on_acoustics_finished(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>, layout: Layout, result: Option<Acoustics>) {
    let (patch, next) = {
        let mut c = ctrl.borrow_mut();
        c.ac_running = false;
        let mut patch = UiPatch::empty();
        if let Some(a) = result {
            patch.acoustics = Some(build_acoustics_patch(&layout, &a));
            c.acoustics = Some(a);
            c.acoustics_for = Some(layout);
            let (guides, markers) = prepare_guides_and_markers(&mut c);
            patch.guides = Some(guides);
            patch.markers = Some(markers);
            // The bass caption quotes the simulation's transition frequency.
            patch.analysis = Some(prepare_analysis_patch(&c));
        }
        let next = c.ac_pending.take().filter(|l| c.acoustics_for.as_ref() != Some(l)).map(|l| {
            let cancel = Arc::new(AtomicBool::new(false));
            c.ac_cancel = cancel.clone();
            c.ac_running = true;
            (l, cancel)
        });
        patch.acoustics_busy = Some(next.is_some());
        (patch, next)
    };
    patch.apply(ui);
    if let Some((layout, cancel)) = next {
        spawn_acoustics_thread(ui.as_weak(), layout, cancel);
    }
}

/// Animate seat and speakers smoothly from the current layout to `target` over `duration_ms`.
fn start_move_animation(
    ctrl: &Rc<RefCell<Controller>>,
    target: Layout,
    duration_ms: u64,
    banner_on_finish: Option<PlannerTip>,
) {
    let weak = Rc::downgrade(ctrl);
    let (ui, ghost_patch) = {
        let mut c = ctrl.borrow_mut();
        c.stop_move_animation();
        c.ghost_timer.stop();
        c.ghost_curve = c.current_curve.clone();
        c.move_anim = Some(MoveAnimation {
            start: c.layout.clone(),
            target,
            started_at: Instant::now(),
            duration: Duration::from_millis(duration_ms.max(1)),
            last_analyze: Instant::now() - Duration::from_secs(1),
            banner_on_finish,
        });
        let mut p = UiPatch::empty();
        p.ghost_curve = Some(c.ghost_curve.clone());
        (c.ui.upgrade(), p)
    };
    if let Some(ui) = ui {
        ghost_patch.apply(&ui);
    }

    let c = ctrl.borrow();
    c.move_timer.start(TimerMode::Repeated, Duration::from_millis(MOVE_FRAME_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let (ui, patch, finished) = {
            let mut c = ctrl.borrow_mut();
            let Some(anim) = c.move_anim.as_mut() else {
                c.move_timer.stop();
                return;
            };
            let raw_t = (anim.started_at.elapsed().as_secs_f64() / anim.duration.as_secs_f64()).clamp(0.0, 1.0);
            if raw_t >= 1.0 {
                let anim = c.move_anim.take().unwrap();
                c.move_timer.stop();
                c.layout = anim.target;
                c.push_undo_step(anim.start);
                c.banner_tip = anim.banner_on_finish;
                c.run_analyze();
                let patch = prepare_full_patch(&mut c, false);
                (c.ui.upgrade(), patch, true)
            } else {
                let eased = ease_out_cubic(raw_t);
                let interp = lerp_layout(&anim.start, &anim.target, eased);
                let do_analyze = anim.last_analyze.elapsed() >= Duration::from_millis(50);
                if do_analyze {
                    anim.last_analyze = Instant::now();
                }
                c.layout = interp;
                let mut patch = UiPatch::empty();
                if do_analyze {
                    c.run_analyze();
                    patch.analysis = Some(prepare_analysis_patch(&c));
                    patch.selection_card = Some(build_selection_card(&c.layout, &c.analysis, c.selected));
                    let (guides, markers) = prepare_guides_and_markers(&mut c);
                    patch.guides = Some(guides);
                    patch.markers = Some(markers);
                }
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                (c.ui.upgrade(), patch, false)
            }
        };

        if let Some(ui) = ui {
            patch.apply(&ui);
        }
        if finished {
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
        }
    });
}

// ------------------------------------------------------------------------------------------
// Setup & callback wiring
// ------------------------------------------------------------------------------------------

/// Wire the `Planner` global to the planner state and push the initial layout.
pub fn setup(ui: &AppWindow) -> PlannerHandle {
    let saved = SavedPlanner::load();
    let initial_analysis = analyze(&saved.layout);
    let initial_curve = curve_path(&initial_analysis.curve);
    let initial_items = build_items(&saved.layout, None);
    let items_model = Rc::new(VecModel::from(initial_items));

    let ctrl = Rc::new(RefCell::new(Controller {
        ui: ui.as_weak(),
        layout: saved.layout,
        analysis: initial_analysis,
        selected: None,
        map_mode: saved.map_mode,
        map_freq: saved.map_freq,
        wave_playing: false,
        mirror_lock: saved.mirror_lock,
        show_reflections: saved.show_reflections,
        show_ceiling: saved.show_ceiling,
        show_intro: saved.show_intro,
        items_model: items_model.clone(),
        marker_actions: Vec::new(),
        current_curve: initial_curve,
        ghost_curve: String::new(),
        banner_tip: None,
        dragging: None,
        drag_start_layout: None,
        resize_start_layout: None,
        undo: UndoStack::new(MAX_UNDO),
        heatmap_gen: 0,
        heatmap_running: false,
        heatmap_cancel: Arc::new(AtomicBool::new(false)),
        heatmap_pending: None,
        cached_heatmap: None,
        cached_ramp: None,
        cached_wave: None,
        cached_is_coarse: false,
        last_drag_map_duration: Duration::ZERO,
        acoustics: None,
        acoustics_for: None,
        ac_running: false,
        ac_cancel: Arc::new(AtomicBool::new(false)),
        ac_pending: None,
        optimizing: false,
        opt_gen: 0,
        opt_cancel: Arc::new(AtomicBool::new(false)),
        move_anim: None,
        move_timer: Timer::default(),
        wave_start: Instant::now(),
        wave_timer: Timer::default(),
        save_timer: Timer::default(),
        save_dirty: false,
        ghost_timer: Timer::default(),
        freq_timer: Timer::default(),
    }));

    ACTIVE.with(|slot| *slot.borrow_mut() = Rc::downgrade(&ctrl));

    // Push static preset lists and initial state before wiring callbacks.
    {
        let p = ui.global::<Planner>();
        let layout_presets: Vec<SharedString> = LAYOUT_PRESET_NAMES.iter().map(|s| (*s).into()).collect();
        p.set_layout_presets(ModelRc::new(VecModel::from(layout_presets)));
        p.set_length_unit(units::field_unit().into());
        p.set_items(ModelRc::from(items_model));
        p.set_heatmap(empty_image());

        let (patch, mirror_lock, show_reflections, show_ceiling) = {
            let mut c = ctrl.borrow_mut();
            let mut patch = prepare_full_patch(&mut c, true);
            patch.items_update = None; // already set above
            patch.optimizing = Some(false);
            patch.sync_options = Some((c.layout.area as i32, c.layout.eq.index(), liveliness_index(c.layout.rt60_s)));
            patch.sync_map = Some((c.map_mode, c.map_freq as f32));
            patch.sync_wave = Some(false);
            patch.sync_intro = Some(c.show_intro);
            (patch, c.mirror_lock, c.show_reflections, c.show_ceiling)
        };
        p.set_mirror_lock(mirror_lock);
        p.set_show_reflections(show_reflections);
        p.set_show_ceiling(show_ceiling);
        patch.apply(ui);
    }

    connect_callbacks(ui, &ctrl);

    // Kick off the initial background heatmap and acoustics without blocking startup.
    if ctrl.borrow().map_mode != MAP_OFF {
        request_heatmap(&ctrl, false, true);
    } else {
        request_acoustics(&ctrl);
    }

    PlannerHandle { ctrl }
}

/// Apply an edit to the layout as one undo step: `edit` returns whether it changed anything.
/// Refreshes the whole view (room fields included), the map and the saved state.
fn commit_edit(ctrl: &Rc<RefCell<Controller>>, banner: Option<PlannerTip>, edit: impl FnOnce(&mut Controller) -> bool) {
    let (ui, patch, changed) = {
        let mut c = ctrl.borrow_mut();
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        let prev = c.layout.clone();
        let changed = edit(&mut c) && c.layout != prev;
        if changed {
            c.layout.clamp_into_room();
            c.push_undo_step(prev);
            c.run_analyze();
            c.ghost_curve.clear();
        }
        if banner.is_some() {
            c.banner_tip = banner;
        }
        if c.selected.is_some_and(|s| s >= item_count(&c.layout)) {
            c.selected = None;
        }
        // Always refresh: an edit that was rejected puts the fields back as they were.
        let mut patch = prepare_full_patch(&mut c, true);
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        (c.ui.upgrade(), patch, changed)
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    if changed {
        request_heatmap(ctrl, false, true);
        schedule_save(ctrl);
    }
}

/// Put `tip` at the top of the hints.
fn show_banner(ctrl: &Rc<RefCell<Controller>>, tip: PlannerTip) {
    let (ui, tips) = {
        let mut c = ctrl.borrow_mut();
        c.banner_tip = Some(tip);
        (c.ui.upgrade(), build_tips(&c.analysis, c.banner_tip.as_ref()))
    };
    if let Some(ui) = ui {
        ui.global::<Planner>().set_tips(ModelRc::new(VecModel::from(tips)));
    }
}

fn room_summary(r: RoomDims) -> String {
    let shape_prefix = match r.footprint {
        Footprint::Rectangle => String::new(),
        Footprint::LShape { .. } => "L-shape · ".to_string(),
        Footprint::UShape { .. } => "U-shape · ".to_string(),
    };
    let dims = match r.ceiling {
        Ceiling::Flat => format!("{} × {} × {}", units::len(r.width), units::len(r.length), units::len(r.height)),
        Ceiling::Slanted { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} sloped ({:.1}°)",
            units::len(r.width),
            units::len(r.length),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        Ceiling::Gable { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} gable ({:.1}°)",
            units::len(r.width),
            units::len(r.length),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        Ceiling::DoubleGable { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} attic ({:.1}°)",
            units::len(r.width),
            units::len(r.length),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        _ => format!("{} × {} × {}", units::len(r.width), units::len(r.length), units::len(r.mean_height())),
    };
    format!("{shape_prefix}{dims}")
}

/// Re-label everything after the length units changed (values are kept as they are, in m).
pub fn refresh_units(ui: &AppWindow) {
    ui.global::<Planner>().set_length_unit(units::field_unit().into());
    with_active(|ctrl| {
        let (ui, patch) = {
            let mut c = ctrl.borrow_mut();
            c.run_analyze(); // tips carry lengths
            c.acoustics_for = None; // so do the acoustics tips
            (c.ui.upgrade(), prepare_full_patch(&mut c, true))
        };
        if let Some(ui) = ui {
            patch.apply(&ui);
        }
        request_acoustics(&ctrl);
    });
}

fn connect_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();

    // ---- item-pressed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_pressed(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, need_heatmap) = {
                let mut c = ctrl.borrow_mut();
                if index < 0 || index as usize >= item_count(&c.layout) {
                    return;
                }
                let idx = index as usize;
                let prev_kind = c.current_map_kind();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.selected = Some(idx);
                // Don't mark `dragging` or show the ghost curve until `item-moved` fires
                // (a plain click without drag won't emit `item-released`).
                c.dragging = None;
                c.drag_start_layout = Some(c.layout.clone());
                let new_kind = c.current_map_kind();

                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(index);
                patch.selection_card = Some(build_selection_card(&c.layout, &c.analysis, c.selected));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = c.map_mode == 1 && new_kind != prev_kind;
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if need_heatmap {
                request_heatmap(&ctrl, false, true);
            }
        });
    }

    // ---- item-moved ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_moved(move |index, x, y| {
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, need_drag_hm) = {
                let mut c = ctrl.borrow_mut();
                if index < 0 || index as usize >= item_count(&c.layout) {
                    return;
                }
                let idx = index as usize;
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                if c.dragging != Some(idx) {
                    c.dragging = Some(idx);
                    c.selected = Some(idx);
                    if c.drag_start_layout.is_none() {
                        c.drag_start_layout = Some(c.layout.clone());
                    }
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                let mirror = c.mirror_lock;
                apply_item_move(&mut c.layout, idx, x as f64, y as f64, mirror);
                c.run_analyze();

                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(index);
                patch.selection_card = Some(build_selection_card(&c.layout, &c.analysis, c.selected));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                patch.analysis = Some(prepare_analysis_patch(&c));
                patch.ghost_curve = Some(c.ghost_curve.clone());
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = object_index(&c.layout, idx).is_none()
                    && c.current_map_kind().is_some_and(|k| heatmap_depends_on_item(k, idx, &c.layout));
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if need_drag_hm {
                request_heatmap(&ctrl, true, false);
            }
        });
    }

    // ---- item-released ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_released(move |index, x, y| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, changed, need_hm) = {
                let mut c = ctrl.borrow_mut();
                let idx = if index >= 0 && (index as usize) < item_count(&c.layout) {
                    Some(index as usize)
                } else {
                    c.dragging
                };
                if let Some(idx) = idx {
                    if x.is_finite() && y.is_finite() {
                        let mirror = c.mirror_lock;
                        apply_item_move(&mut c.layout, idx, x as f64, y as f64, mirror);
                    }
                }
                c.dragging = None;
                let start = c.drag_start_layout.take();
                let changed = start.as_ref().is_some_and(|s| *s != c.layout);
                if let Some(prev) = start {
                    if changed {
                        c.push_undo_step(prev);
                        c.run_analyze();
                    }
                }
                let need_hm = changed
                    && c.current_map_kind().is_some_and(|k| {
                        idx.is_none_or(|i| heatmap_depends_on_item(k, i, &c.layout)) || c.cached_is_coarse
                    });
                let patch = prepare_full_patch(&mut c, false);
                (c.ui.upgrade(), patch, changed, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                schedule_save(&ctrl);
            }
            if need_hm {
                request_heatmap(&ctrl, false, true);
            }
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
        });
    }

    // ---- background-clicked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_background_clicked(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, need_hm) = {
                let mut c = ctrl.borrow_mut();
                c.dragging = None;
                c.drag_start_layout = None;
                if c.selected.is_none() {
                    return;
                }
                let prev_kind = c.current_map_kind();
                c.selected = None;
                let new_kind = c.current_map_kind();
                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(-1);
                patch.selection_card = Some(SelectionCard::default());
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                let need_hm = c.map_mode == 1 && new_kind != prev_kind;
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if need_hm {
                request_heatmap(&ctrl, false, true);
            }
        });
    }

    // ---- marker-clicked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_marker_clicked(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, opt_patch, target) = {
                let mut c = ctrl.borrow_mut();
                let action = index.try_into().ok().and_then(|i: usize| c.marker_actions.get(i).copied());
                if let Some(MarkerAction::TogglePanel { wall, coord, x, y }) = action {
                    drop(c);
                    commit_edit(&ctrl, None, move |c| {
                        let room = c.layout.room;
                        let before = c.layout.panels.len();
                        c.layout.panels.retain(|p| !p.covers_on_coord(wall, coord, room, x, y));
                        if c.layout.panels.len() == before {
                            let at = if matches!(wall, Wall::Left | Wall::Right) { y } else { x };
                            c.layout.panels.push(Panel { wall, at, width: PANEL_WIDTH_M, coord });
                        }
                        true
                    });
                    return;
                }
                let Some(MarkerAction::MoveItem { item_idx, x, y }) = action else { return };
                let opt_stopped = c.cancel_optimize();
                c.banner_tip = None;
                let mut target = c.layout.clone();
                apply_item_move(&mut target, item_idx, x, y, c.mirror_lock);
                let mut patch = UiPatch::empty();
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch, target)
            };
            if let Some(ui) = ui {
                opt_patch.apply(&ui);
            }
            start_move_animation(&ctrl, target, MARKER_ANIM_MS, None);
        });
    }

    // ---- remove-selected ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_remove_selected(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let Some(idx) = c.selected.filter(|&i| i >= 1 && i < item_count(&c.layout)) else { return };
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.banner_tip = None;
                c.ghost_curve.clear();
                let prev = c.layout.clone();
                if let Some(k) = object_index(&c.layout, idx) {
                    c.layout.objects.remove(k);
                } else {
                    c.layout.speakers.remove(idx - 1);
                }
                c.selected = None;
                c.push_undo_step(prev);
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, false);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }

    // ---- add-item ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_item(move |kind| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.banner_tip = None;
                c.ghost_curve.clear();
                let role = if kind == 1 { Role::Sub } else { pick_next_main_role(&c.layout.speakers) };
                let prev = c.layout.clone();
                let pos = c.layout.spot_for_new(role);
                c.layout.speakers.push(PlannedSpeaker::new(role, pos));
                c.layout.clamp_into_room();
                c.selected = Some(c.layout.speakers.len());
                c.push_undo_step(prev);
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, false);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }

    // ---- add-object ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_object(move |kind| {
            let Some(&kind) = usize::try_from(kind).ok().and_then(|i| ObjectKind::ALL.get(i)) else { return };
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let object = c.layout.new_object(kind);
                c.layout.objects.push(object);
                c.selected = Some(object_item(&c.layout, c.layout.objects.len() - 1));
                true
            });
        });
    }

    // ---- panel-clicked (take a panel away) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_clicked(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| match usize::try_from(index) {
                Ok(i) if i < c.layout.panels.len() => {
                    c.layout.panels.remove(i);
                    true
                }
                _ => false,
            });
        });
    }

    // ---- room-resized ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_resized(move |w, l| {
            if !w.is_finite() || !l.is_finite() {
                return;
            }
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, want_hm) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                if c.resize_start_layout.is_none() {
                    c.resize_start_layout = Some(c.layout.clone());
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                c.layout.room.width = (w as f64).clamp(1.5, 15.0);
                c.layout.room.length = (l as f64).clamp(1.5, 15.0);
                c.layout.room = c.layout.room.normalized();
                c.layout.clamp_into_room();
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, true);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let want_hm = c.map_mode != MAP_OFF;
                (c.ui.upgrade(), patch, want_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if want_hm {
                request_heatmap(&ctrl, true, false);
            } else {
                request_acoustics(&ctrl);
            }
        });
    }

    // ---- room-resize-done ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_resize_done(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                let start = c.resize_start_layout.take();
                let changed = start.as_ref().is_some_and(|s| *s != c.layout);
                if let Some(prev) = start {
                    if changed {
                        c.push_undo_step(prev);
                    }
                }
                let mut patch = UiPatch::empty();
                patch.history = Some((c.undo.can_undo(), c.undo.can_redo()));
                (c.ui.upgrade(), patch, changed)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
        });
    }

    // ---- room-dims-entered ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_dims_entered(move |w, l, h| {
            let Some(ctrl) = weak.upgrade() else { return };
            let parsed = parse_room_dims(w.as_str(), l.as_str(), h.as_str(), ctrl.borrow().layout.room);
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        // Restore valid room dims to the UI if input was invalid.
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims)
                        if (dims.width - c.layout.room.width).abs() < 1e-4
                            && (dims.length - c.layout.room.length).abs() < 1e-4
                            && (dims.height - c.layout.room.height).abs() < 1e-4
                            && dims.ceiling == c.layout.room.ceiling
                            && dims.footprint == c.layout.room.footprint =>
                    {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- ceiling-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_changed(move |kind, dir, high_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed = apply_ceiling_edit(cur, kind, dir, high_text.as_str());
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- ceiling-angle-entered ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_angle_entered(move |angle_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed = parse_angle_deg(angle_text.as_str()).and_then(|deg| cur.with_slope_angle_deg(deg, 40.0));
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- ceiling-run-entered (4-way Attic slope run) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_run_entered(move |run_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let (cur_run, _, _) = ceiling_run_state(cur);
            let max_run = 0.5 * cur.width.min(cur.length);
            let parsed =
                parse_len(run_text.as_str(), cur_run, 0.05, max_run).and_then(|r| cur.with_double_gable_run(r));
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- shape-changed (Rect / L-Shape / U-Shape, corner/side, cutout dims) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_shape_changed(move |kind, orient, cw_text, cl_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed = apply_shape_edit(cur, kind, orient, cw_text.as_str(), cl_text.as_str());
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some(c.layout.room);
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- cutout-resized (live drag of L inner corner or U notch edges) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_cutout_resized(move |cw, cl, offset| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, want_hm) = {
                let mut c = ctrl.borrow_mut();
                let Some(next_room) = apply_cutout_resize(c.layout.room, cw as f64, cl as f64, offset as f64) else {
                    return;
                };
                if next_room == c.layout.room {
                    return;
                }
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                if c.resize_start_layout.is_none() {
                    c.resize_start_layout = Some(c.layout.clone());
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                c.layout.room = next_room;
                c.layout.clamp_into_room();
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, true);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let want_hm = c.map_mode != MAP_OFF;
                (c.ui.upgrade(), patch, want_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if want_hm {
                request_heatmap(&ctrl, true, false);
            } else {
                request_acoustics(&ctrl);
            }
        });
    }

    // ---- cutout-resize-done ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_cutout_resize_done(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                let start = c.resize_start_layout.take();
                let changed = start.as_ref().is_some_and(|s| *s != c.layout);
                if let Some(prev) = start {
                    if changed {
                        c.push_undo_step(prev);
                    }
                }
                let mut patch = UiPatch::empty();
                patch.history = Some((c.undo.can_undo(), c.undo.can_redo()));
                (c.ui.upgrade(), patch, changed)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
        });
    }

    // ---- layout-preset ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_layout_preset(move |index| {
            let Some(&preset) = index.try_into().ok().and_then(|i: usize| LAYOUT_PRESETS.get(i)) else {
                return;
            };
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.banner_tip = None;
                c.ghost_curve.clear();
                let prev = c.layout.clone();
                let mut next = Layout::preset(c.layout.room, preset);
                next.area = c.layout.area;
                next.eq = c.layout.eq;
                next.rt60_s = c.layout.rt60_s;
                c.layout = next;
                if c.selected.is_some_and(|s| s >= item_count(&c.layout)) {
                    c.selected = None;
                }
                c.push_undo_step(prev);
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, false);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }

    // ---- selected-position-entered (exact position typed in the selection card) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_selected_position_entered(move |x, y, z, depth| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let Some(idx) = c.selected else { return false };
                let room = c.layout.room;
                let mirror = c.mirror_lock;
                if let Some(k) = object_index(&c.layout, idx) {
                    // Left edge, front edge, width, depth.
                    let o = c.layout.objects[k];
                    let parsed = (
                        parse_len(&x, o.x, 0.0, room.width),
                        parse_len(&y, o.y, 0.0, room.length),
                        parse_len(&z, o.w, 0.1, room.width),
                        parse_len(&depth, o.d, 0.1, room.length),
                    );
                    let (Some(nx), Some(ny), Some(nw), Some(nd)) = parsed else { return false };
                    let next = RoomObject { x: nx, y: ny, w: nw, d: nd, ..o }.clamped(room);
                    c.layout.objects[k] = next;
                    return next != o;
                }
                let (cur, cur_depth) = if idx == 0 {
                    (c.layout.seat, 0.0)
                } else {
                    match c.layout.speakers.get(idx - 1) {
                        Some(sp) => (sp.pos, sp.depth()),
                        None => return false,
                    }
                };
                let max_z = room.ceiling_height_at(cur.x, cur.y);
                let parsed = (
                    parse_len(&x, cur.x, 0.0, room.width),
                    parse_len(&y, cur.y, 0.0, room.length),
                    parse_len(&z, cur.z, 0.0, room.max_height().max(max_z)),
                );
                let (Some(nx), Some(ny), Some(nz)) = parsed else { return false };
                let ceil_at = room.ceiling_height_at(nx, ny);
                let nz = nz.clamp(WALL_MARGIN_M, (ceil_at - WALL_MARGIN_M).max(WALL_MARGIN_M));
                let before = c.layout.clone();
                if nx != cur.x || ny != cur.y {
                    apply_item_move(&mut c.layout, idx, nx, ny, mirror);
                }
                let partner = if idx > 0 && mirror { c.layout.mirror_of(idx - 1) } else { None };
                if idx == 0 {
                    c.layout.seat.z = nz;
                } else {
                    let new_depth = if idx > 0 && !depth.trim().is_empty() {
                        parse_len(&depth, cur_depth, 0.05, 1.5)
                    } else {
                        None
                    };
                    for k in std::iter::once(idx - 1).chain(partner) {
                        let sp = &mut c.layout.speakers[k];
                        if nz != cur.z {
                            sp.pos.z = nz;
                        }
                        if let Some(d) = new_depth.filter(|d| *d != cur_depth) {
                            sp.cabinet_m = d;
                        }
                    }
                }
                c.layout != before
            });
        });
    }

    // ---- selected-kind-chosen / selected-woofer-entered (stand-mount or tower) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_selected_kind_chosen(move |tower| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let Some(i) = c.selected.filter(|&i| i > 0) else { return false };
                let kind = if tower { SpeakerKind::Tower } else { SpeakerKind::StandMount };
                if !c.layout.speakers.get(i - 1).is_some_and(|sp| !sp.role.is_sub() && sp.kind != kind) {
                    return false;
                }
                // A mirrored pair is the same model.
                let partner = if c.mirror_lock { c.layout.mirror_of(i - 1) } else { None };
                for k in std::iter::once(i - 1).chain(partner) {
                    c.layout.speakers[k].kind = kind;
                }
                true
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_selected_woofer_entered(move |text| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let Some(i) = c.selected.filter(|&i| i > 0) else { return false };
                let Some(sp) = c.layout.speakers.get(i - 1).filter(|sp| sp.is_tower()) else { return false };
                let cur = sp.bass_z();
                let top = (c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y) - WALL_MARGIN_M).max(WALL_MARGIN_M);
                let Some(z) = parse_len(&text, cur, 0.05, top) else { return false };
                if z == cur {
                    return false;
                }
                let partner = if c.mirror_lock { c.layout.mirror_of(i - 1) } else { None };
                for k in std::iter::once(i - 1).chain(partner) {
                    c.layout.speakers[k].woofer_z = z;
                }
                true
            });
        });
    }

    // ---- selected-height-entered (furniture) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_selected_height_entered(move |text| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let Some(k) = c.selected.and_then(|i| object_index(&c.layout, i)) else { return false };
                let o = c.layout.objects[k];
                if !o.kind.has_height() {
                    return false;
                }
                let (lo, hi) = sph_core::planner::OBJECT_HEIGHT_RANGE_M;
                let cur = o.height();
                let max_h = c.layout.room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
                let Some(h) = parse_len(&text, cur, lo, hi.min(max_h)) else { return false };
                if (h - cur).abs() < 1e-9 {
                    return false;
                }
                c.layout.objects[k].h = h;
                true
            });
        });
    }

    // ---- pin-toggled (Auto-place leaves pinned things where they are) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_pin_toggled(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, |c| {
                match c.selected {
                    Some(0) => c.layout.seat_pinned = !c.layout.seat_pinned,
                    Some(i) => {
                        let Some(sp) = c.layout.speakers.get(i - 1) else { return false };
                        let pin = !sp.pinned;
                        // A mirrored pair moves together, so it is pinned together.
                        let partner = c.layout.mirror_of(i - 1);
                        for k in std::iter::once(i - 1).chain(partner) {
                            c.layout.speakers[k].pinned = pin;
                        }
                    }
                    None => return false,
                }
                true
            });
        });
    }

    // ---- export-layout / import-layout ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_export_layout(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let layout = ctrl.borrow().layout.clone();
            let Some(path) = rfd::FileDialog::new()
                .set_title("Export the room layout")
                .set_file_name(format!("room-layout.{LAYOUT_FILE_EXT}"))
                .add_filter("Room layout", &[LAYOUT_FILE_EXT])
                .save_file()
            else {
                return;
            };
            let tip = match LayoutFile::new(layout).save(&path) {
                Ok(()) => PlannerTip {
                    kind: 1,
                    text: format!("Room layout exported to {}.", path.display()).into(),
                    detail: "".into(),
                },
                Err(e) => PlannerTip {
                    kind: 2,
                    text: format!("Could not export the room layout: {e}").into(),
                    detail: "".into(),
                },
            };
            show_banner(&ctrl, tip);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_import_layout(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(path) = rfd::FileDialog::new()
                .set_title("Import a room layout")
                .add_filter("Room layout", &[LAYOUT_FILE_EXT, "json"])
                .add_filter("All files", &["*"])
                .pick_file()
            else {
                return;
            };
            match LayoutFile::load(&path) {
                Ok(imported) => {
                    let tip = PlannerTip {
                        kind: 1,
                        text: format!(
                            "Imported {}: {}.",
                            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                            room_summary(imported.room)
                        )
                        .into(),
                        detail: "".into(),
                    };
                    commit_edit(&ctrl, Some(tip), move |c| {
                        c.selected = None;
                        c.layout = imported;
                        true
                    });
                }
                Err(e) => show_banner(
                    &ctrl,
                    PlannerTip { kind: 2, text: format!("Could not import that file: {e}").into(), detail: "".into() },
                ),
            }
        });
    }

    // ---- arrange (aim at a wall or corner) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_arrange(move |index| {
            let Some(&anchor) = index.try_into().ok().and_then(|i: usize| Anchor::ALL.get(i)) else {
                return;
            };
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, opt_patch, target) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.banner_tip = None;
                let target = c.layout.arrange(anchor);
                let mut patch = UiPatch::empty();
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch, target)
            };
            if let Some(ui) = ui {
                opt_patch.apply(&ui);
            }
            let what = match anchor.wall() {
                Some(_) => format!("Speakers set up along the {}, the seat facing them.", anchor.name()),
                None => format!("Speakers set up across the {} at 45°, the seat on its diagonal.", anchor.name()),
            };
            let tip = PlannerTip {
                kind: 1,
                text: what.into(),
                detail: "Auto-place can fine-tune the positions from here.".into(),
            };
            start_move_animation(&ctrl, target, AUTO_PLACE_ANIM_MS, Some(tip));
        });
    }

    // ---- map-mode-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_map_mode_changed(move |mode| {
            let mode = mode.clamp(0, MAP_OFF);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, changed) = {
                let mut c = ctrl.borrow_mut();
                if c.map_mode == mode {
                    (None, false)
                } else {
                    c.map_mode = mode;
                    if mode != 2 {
                        c.stop_wave_animation();
                    }
                    (c.ui.upgrade(), true)
                }
            };
            if changed {
                if let Some(ui) = ui {
                    ui.global::<Planner>().set_map_mode(mode);
                }
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- map-freq-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_map_freq_changed(move |hz| {
            if !hz.is_finite() {
                return;
            }
            let hz = (hz as f64).clamp(20.0, 200.0);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, caption_patch, active_freq_mode) = {
                let mut c = ctrl.borrow_mut();
                if (c.map_freq - hz).abs() < 0.05 {
                    return;
                }
                c.map_freq = hz;
                if c.map_mode == 2 {
                    let mut p = UiPatch::empty();
                    p.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.upgrade(), Some(p), true)
                } else {
                    (None, None, false)
                }
            };
            if let (Some(ui), Some(patch)) = (ui, caption_patch) {
                patch.apply(&ui);
            }
            if active_freq_mode {
                request_heatmap(&ctrl, true, false);
                let weak_refine = Rc::downgrade(&ctrl);
                ctrl.borrow().freq_timer.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
                    if let Some(ctrl) = weak_refine.upgrade() {
                        if ctrl.borrow().map_mode == 2 {
                            request_heatmap(&ctrl, false, true);
                        }
                    }
                });
            }
            schedule_save(&ctrl);
        });
    }

    // ---- wave-toggled ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_wave_toggled(move |playing| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, img_to_push, should_start_timer) = {
                let mut c = ctrl.borrow_mut();
                c.wave_playing = playing;
                if playing && c.map_mode == 2 {
                    c.wave_start = Instant::now();
                    let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());
                    let img = c.cached_wave.as_ref().map(|f| Image::from_rgba8(render_wave_frame(f, 0.0, dark)));
                    (c.ui.upgrade(), img, true)
                } else {
                    c.stop_wave_animation();
                    let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());
                    let img = if c.map_mode == 2 {
                        c.active_cached_heatmap().map(|hm| Image::from_rgba8(render_heatmap(hm, dark).buffer))
                    } else {
                        None
                    };
                    (c.ui.upgrade(), img, false)
                }
            };
            if let (Some(ui), Some(img)) = (ui, img_to_push) {
                ui.global::<Planner>().set_heatmap(img);
            }
            if should_start_timer {
                start_wave_timer(&ctrl);
            }
        });
    }

    // ---- mode-picked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_mode_picked(move |hz| {
            if !hz.is_finite() {
                return;
            }
            let hz = (hz as f64).clamp(20.0, 200.0);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                c.map_mode = 2;
                c.map_freq = hz;
                let mut patch = UiPatch::empty();
                patch.sync_map = Some((2, hz as f32));
                patch.legend = Some(prepare_legend_patch(&c, None));
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }

    // ---- options-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_options_changed(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(ui) = ctrl.borrow().ui.upgrade() else { return };
            let pg = ui.global::<Planner>();
            let mirror_lock = pg.get_mirror_lock();
            let show_reflections = pg.get_show_reflections();
            let show_ceiling = pg.get_show_ceiling();
            let area = pg.get_area_index().clamp(0, 2) as u8;
            let eq = EqPlan::from_index(pg.get_eq_index().clamp(0, 2));
            let live = pg.get_liveliness_index();

            let (patch, need_hm) = {
                let mut c = ctrl.borrow_mut();
                // Only an actual change of the control rewrites the RT60 (a hand-edited value stays).
                let rt60 = if live != liveliness_index(c.layout.rt60_s) {
                    Liveliness::ALL[live.clamp(0, 2) as usize].rt60_s()
                } else {
                    c.layout.rt60_s
                };
                let live_changed = rt60 != c.layout.rt60_s;
                let analysis_changed = c.layout.area != area || c.layout.eq != eq || live_changed;
                let mirror_changed = c.mirror_lock != mirror_lock;
                c.mirror_lock = mirror_lock;
                c.show_reflections = show_reflections;
                c.show_ceiling = show_ceiling;
                c.layout.area = area;
                c.layout.eq = eq;
                c.layout.rt60_s = rt60;
                let mut opt_stopped = false;
                if analysis_changed {
                    opt_stopped = c.cancel_optimize();
                    c.run_analyze();
                }
                let mut patch = UiPatch::empty();
                if analysis_changed {
                    patch.analysis = Some(prepare_analysis_patch(&c));
                }
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                patch.legend = Some(prepare_legend_patch(&c, c.cached_ramp));
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = (analysis_changed && (c.map_mode == 0 || c.map_mode == 1))
                    || (mirror_changed && c.map_mode == 1)
                    || (live_changed && (c.map_mode == 2 || c.map_mode == MAP_CLARITY));
                (patch, need_hm)
            };
            patch.apply(&ui);
            if need_hm {
                request_heatmap(&ctrl, false, true);
            } else {
                // Room sound changes the acoustics even when no map needs redrawing.
                request_acoustics(&ctrl);
            }
            schedule_save(&ctrl);
        });
    }

    // ---- auto-place ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_auto_place(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui_weak, start_layout, old_score, opt_gen, cancel) = {
                let mut c = ctrl.borrow_mut();
                if c.optimizing {
                    return;
                }
                c.stop_move_animation();
                c.optimizing = true;
                c.opt_gen = c.opt_gen.wrapping_add(1);
                let cancel = Arc::new(AtomicBool::new(false));
                c.opt_cancel = cancel.clone();
                (c.ui.clone(), c.layout.clone(), c.analysis.scores.overall, c.opt_gen, cancel)
            };
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<Planner>().set_optimizing(true);
            }

            std::thread::spawn(move || {
                let what = OptimizeWhat { seat: true, mains: true, subs: true };
                let result = optimize(&start_layout, what, &cancel).map(|best| {
                    let score = analyze(&best).scores.overall;
                    (best, score)
                });
                let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                    with_active(|ctrl| {
                        on_optimize_finished(&ui, &ctrl, opt_gen, start_layout, old_score, result);
                    });
                });
            });
        });
    }

    // ---- undo ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_undo(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            apply_history_step(&ctrl, true);
        });
    }

    // ---- redo ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_redo(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            apply_history_step(&ctrl, false);
        });
    }

    // ---- intro-dismissed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_intro_dismissed(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, saved) = {
                let mut c = ctrl.borrow_mut();
                c.show_intro = false;
                c.save_dirty = false;
                (c.ui.upgrade(), c.saved_state())
            };
            if let Some(ui) = ui {
                ui.global::<Planner>().set_show_intro(false);
            }
            saved.save();
        });
    }
}

fn on_optimize_finished(
    ui: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    opt_gen: u64,
    start_layout: Layout,
    old_score: f64,
    result: Option<(Layout, f64)>,
) {
    let outcome = {
        let mut c = ctrl.borrow_mut();
        if opt_gen != c.opt_gen {
            return;
        }
        c.optimizing = false;
        // Moving the seat or a speaker off a bed or desk is worth it even if it costs points.
        let freed = |best: &Layout| blocked_by_objects(&start_layout) && !blocked_by_objects(best);
        match result {
            Some((best, new_score)) if best != start_layout && (new_score > old_score + 0.25 || freed(&best)) => {
                let freed_lower = freed(&best) && new_score < old_score;
                let tip = PlannerTip {
                    kind: if freed_lower { 0 } else { 1 },
                    detail: if freed_lower {
                        "The best spots were under furniture. Pin what must stay, or move the furniture, to compare."
                            .into()
                    } else {
                        "".into()
                    },
                    text: if freed(&best) {
                        if freed_lower {
                            format!("Auto-place moved items off the furniture: score {old_score:.0} → {new_score:.0}.")
                        } else {
                            format!("Auto-place moved things off the furniture and raised the score to {new_score:.0}.")
                        }
                    } else if new_score.round() > old_score.round() {
                        format!("Auto-place raised the score from {old_score:.0} to {new_score:.0}.")
                    } else {
                        format!("Auto-place fine-tuned the layout (+{:.1} points).", new_score - old_score)
                    }
                    .into(),
                };
                Ok((best, tip))
            }
            Some(_) => {
                let everything_pinned = c.layout.seat_pinned && c.layout.speakers.iter().all(|sp| sp.pinned);
                let any_pinned = c.layout.seat_pinned || c.layout.speakers.iter().any(|sp| sp.pinned);
                let text = if everything_pinned {
                    "Everything is pinned. Unpin the seat or a speaker for Auto-place to move it."
                } else if any_pinned {
                    "Already the best layout the model finds with these pins."
                } else {
                    "Already the best layout the model finds."
                };
                c.banner_tip = Some(PlannerTip { kind: 0, text: text.into(), detail: "".into() });
                Err(build_tips(&c.analysis, c.banner_tip.as_ref()))
            }
            None => Err(build_tips(&c.analysis, c.banner_tip.as_ref())),
        }
    };

    ui.global::<Planner>().set_optimizing(false);
    match outcome {
        Ok((best, tip)) => {
            start_move_animation(ctrl, best, AUTO_PLACE_ANIM_MS, Some(tip));
        }
        Err(tips) => {
            ui.global::<Planner>().set_tips(ModelRc::new(VecModel::from(tips)));
        }
    }
}

fn apply_history_step(ctrl: &Rc<RefCell<Controller>>, is_undo: bool) {
    let (ui, patch) = {
        let mut c = ctrl.borrow_mut();
        let current = c.layout.clone();
        let restored = if is_undo { c.undo.undo(current) } else { c.undo.redo(current) };
        let Some(next) = restored else { return };
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        c.ghost_timer.stop();
        c.ghost_curve.clear();
        c.banner_tip = None;
        c.layout = next;
        if c.selected.is_some_and(|s| s >= item_count(&c.layout)) {
            c.selected = None;
        }
        c.run_analyze();
        let mut patch = prepare_full_patch(&mut c, true);
        patch.sync_options = Some((c.layout.area as i32, c.layout.eq.index(), liveliness_index(c.layout.rt60_s)));
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        (c.ui.upgrade(), patch)
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    request_heatmap(ctrl, false, true);
    schedule_save(ctrl);
}

// ------------------------------------------------------------------------------------------
// Unit tests
// ------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::render::*;
    use super::*;

    fn sample_layout() -> Layout {
        Layout {
            room: RoomDims::new(4.5, 6.0, 2.6),
            seat: Point3::new(2.25, 3.7, 1.1),
            seat_pinned: false,
            speakers: vec![
                PlannedSpeaker::new(Role::Left, Point3::new(1.1, 0.9, 1.0)),
                PlannedSpeaker::new(Role::Right, Point3::new(3.4, 0.9, 1.0)),
                PlannedSpeaker::new(Role::Sub, Point3::new(0.6, 0.5, 0.35)),
            ],
            area: 1,
            crossover_hz: 80.0,
            eq: EqPlan::CutOnly,
            rt60_s: 0.4,
            objects: Vec::new(),
            panels: Vec::new(),
        }
    }

    #[test]
    fn objects_follow_the_speakers_in_the_item_list_and_stay_in_the_room() {
        let mut layout = sample_layout();
        layout.objects.push(RoomObject::new(ObjectKind::Bed, 1.0, 5.0));
        layout.objects.push(RoomObject::new(ObjectKind::Rug, 2.25, 2.5));
        assert_eq!(item_count(&layout), 6);
        assert_eq!(object_index(&layout, 3), None);
        assert_eq!(object_index(&layout, 4), Some(0));
        assert_eq!(object_index(&layout, 5), Some(1));
        assert_eq!(object_index(&layout, 6), None);
        let items = build_items(&layout, Some(5));
        assert_eq!(items.len(), 6);
        assert_eq!((items[4].kind, items[5].kind), (3, 4));
        assert!(items[5].selected && (items[4].width - 1.6).abs() < 1e-6);

        // Dragged into a corner: its whole rectangle stays inside.
        apply_item_move(&mut layout, 4, -3.0, 99.0, true);
        let bed = layout.objects[0];
        assert!((bed.x, bed.y + bed.d) == (0.0, layout.room.length), "{bed:?}");

        // Its card has edge and size fields and no pin; maps don't depend on where it is except for
        // the best spot.
        let card = build_selection_card(&layout, &analyze(&layout), Some(4));
        assert_eq!(card.title, "Bed");
        assert!(card.removable && !card.pinnable);
        assert_eq!(card.labels[2], "WIDTH");
        assert!(heatmap_depends_on_item(MapKind::Seat, 4, &layout));
        assert!(!heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 4, &layout));
    }

    #[test]
    fn quality_colour_ramp_endpoints_and_midpoint() {
        assert_eq!(quality_color(0.0), QUALITY_LO);
        assert_eq!(quality_color(-1.0), QUALITY_LO);
        assert_eq!(quality_color(0.5), QUALITY_MID);
        assert_eq!(quality_color(1.0), QUALITY_HI);
        assert_eq!(quality_color(2.0), QUALITY_HI);
        let q25 = quality_color(0.25);
        assert!(q25.0 > 235 && q25.1 > 100 && q25.1 < 125);
    }

    #[test]
    fn diverging_colour_zero_is_transparent_and_signs_split() {
        let zero = diverging_pixel(0.0, 0.6, 1.0);
        assert_eq!(zero.a, 0);
        let loud = diverging_pixel(1.0, 0.6, 1.0);
        assert_eq!((loud.r, loud.g, loud.b), FREQ_HI);
        assert!(loud.a > 140);
        let quiet = diverging_pixel(-1.0, 0.6, 1.0);
        assert_eq!((quiet.r, quiet.g, quiet.b), FREQ_LO);
        assert_eq!(quiet.a, loud.a);
        assert_eq!(diverging_pixel(f64::NAN, 0.6, 1.0).a, 0);
    }

    #[test]
    fn bilinear_sampling_handles_finite_nan_and_soft_edges() {
        // 2×2 grid:
        // [ 0.0, 1.0 ]
        // [ NaN, 1.0 ]
        let vals = [0.0, 1.0, f64::NAN, 1.0];
        // Exact centre of cell (0,0) -> 0.0, full coverage.
        let (v, cov) = sample_bilinear(&vals, 2, 2, 0.0, 0.0).unwrap();
        assert!((v - 0.0).abs() < 1e-12);
        assert!((cov - 1.0).abs() < 1e-12);

        // Midpoint of top row -> 0.5, full coverage.
        let (v, cov) = sample_bilinear(&vals, 2, 2, 0.5, 0.0).unwrap();
        assert!((v - 0.5).abs() < 1e-12);
        assert!((cov - 1.0).abs() < 1e-12);

        // Centre of all 4 cells: one NaN has weight 0.25 -> coverage = 0.75,
        // finite weighted average = (0.25*0 + 0.25*1 + 0.25*1) / 0.75 = 2/3.
        let (v, cov) = sample_bilinear(&vals, 2, 2, 0.5, 0.5).unwrap();
        assert!((cov - 0.75).abs() < 1e-12);
        assert!((v - 2.0 / 3.0).abs() < 1e-12);

        // Exact centre of the NaN cell (0,1) -> None (fully transparent).
        assert!(sample_bilinear(&vals, 2, 2, 0.0, 1.0).is_none());

        // Halfway between (0,0) and NaN (0,1) -> value stays 0.0 (no bleed), coverage 0.5.
        let (v, cov) = sample_bilinear(&vals, 2, 2, 0.0, 0.5).unwrap();
        assert!((v - 0.0).abs() < 1e-12);
        assert!((cov - 0.5).abs() < 1e-12);
    }

    #[test]
    fn percentile_stretch_and_quality_render_with_contours() {
        let nx = 20;
        let ny = 20;
        let mut values = vec![0.0; nx * ny];
        for j in 0..ny {
            for i in 0..nx {
                values[j * nx + i] = if j < 2 { f64::NAN } else { 0.4 + 0.5 * (i as f64 / (nx - 1) as f64) };
            }
        }
        let hm =
            Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best: Some((4.2, 3.0)), current: Some(0.65) };
        let rendered = render_heatmap(&hm, false);
        assert!(rendered.ramp.has_data);
        assert!(rendered.ramp.lo > 0.4 && rendered.ramp.lo < 0.46);
        assert!(rendered.ramp.hi > 0.84 && rendered.ramp.hi < 0.90);
        let w = rendered.buffer.width() as usize;
        let h = rendered.buffer.height() as usize;
        assert!((120..=700).contains(&w) && (120..=700).contains(&h));
        // Top row lies inside the NaN strip -> transparent.
        assert_eq!(rendered.buffer.as_slice()[w / 2].a, 0);
        // Bottom row lies inside valid area -> semi-transparent colour.
        let bottom = rendered.buffer.as_slice()[(h - 1) * w + w / 2];
        assert!(bottom.a > 100 && bottom.a < 210);
    }

    #[test]
    fn wave_field_oscillates_with_half_cycle_sign_flip() {
        let hm = Heatmap {
            kind: MapKind::Frequency { hz: 50.0 },
            nx: 8,
            ny: 8,
            values: vec![6.0; 64],
            phase: Some(vec![0.0; 64]),
            best: None,
            current: None,
        };
        let rendered = render_heatmap(&hm, false);
        let field = rendered.wave.expect("frequency map produces WaveField");
        let f0 = render_wave_frame(&field, 0.0, false);
        let f_half = render_wave_frame(&field, WAVE_CYCLE_S * 0.5, false);
        let p0 = f0.as_slice()[f0.as_slice().len() / 2];
        let ph = f_half.as_slice()[f_half.as_slice().len() / 2];
        assert_eq!((p0.r, p0.g, p0.b), FREQ_HI);
        assert_eq!((ph.r, ph.g, ph.b), FREQ_LO);
        assert!(p0.a > 100 && ph.a > 100);

        // Outgoing travelling wave P(x) = e^{-j k x} (phase = -π/2 at cell 1): at t = T/4 (θ = π/2),
        // cos(phase + θ) = cos(0) = +1 (crest advances outward in +x, not backward into the source).
        let hm_travel = Heatmap {
            kind: MapKind::Frequency { hz: 50.0 },
            nx: 4,
            ny: 4,
            values: vec![6.0; 16],
            phase: Some(vec![-std::f64::consts::FRAC_PI_2; 16]),
            best: None,
            current: None,
        };
        let field_t = render_heatmap(&hm_travel, false).wave.unwrap();
        let f_qtr = render_wave_frame(&field_t, WAVE_CYCLE_S * 0.25, false);
        let pq = f_qtr.as_slice()[f_qtr.as_slice().len() / 2];
        assert_eq!((pq.r, pq.g, pq.b), FREQ_HI);
        assert!(pq.a > 100);
    }

    #[test]
    fn curve_path_maps_viewbox_and_clamps_y() {
        let path = curve_path(&[(20.0, 0.0), (250.0, 0.0), (250.0, 30.0), (20.0, -30.0)]);
        assert_eq!(path, "M 0.0 150.0 L 1000.0 150.0 L 1000.0 0.0 L 0.0 300.0");
        // Geometric midpoint of 20 and 250 Hz is sqrt(5000) ≈ 70.7107 Hz -> x = 500.0.
        let mid = curve_path(&[(5000.0_f64.sqrt(), 5.0)]);
        assert_eq!(mid, "M 500.0 100.0");
        assert_eq!(curve_path(&[]), "");
    }

    #[test]
    fn role_picking_follows_canonical_order() {
        let mut sp = Vec::new();
        let expected = [
            Role::Left,
            Role::Right,
            Role::Center,
            Role::SurroundLeft,
            Role::SurroundRight,
            Role::RearLeft,
            Role::RearRight,
            Role::Other,
            Role::Other,
        ];
        for want in expected {
            let picked = pick_next_main_role(&sp);
            assert_eq!(picked, want);
            sp.push(PlannedSpeaker::new(picked, Point3::default()));
        }
    }

    #[test]
    fn seat_faces_the_pair_and_mirror_follows_its_axis() {
        let room = living_room_dims();

        // Corner layout: dragging Left mirrors Right about the corner's diagonal.
        let mut lay = Layout::preset(room, LayoutPreset::Stereo).arrange(Anchor::FrontLeft);
        apply_item_move(&mut lay, 1, 0.3, 2.4, true);
        let (s, l, r) = (lay.seat, lay.speakers[0].pos, lay.speakers[1].pos);
        assert!((r.x - (s.x + (l.y - s.y))).abs() < 1e-9 && (r.y - (s.y + (l.x - s.x))).abs() < 1e-9);
        let items = build_items(&lay, None);
        assert!((items[0].angle + 135.0).abs() < 1e-3, "seat angle {}", items[0].angle);
        let o = orientation_of(&lay);
        assert_eq!(o.anchor, Anchor::FrontLeft);
        assert!(o.label.contains("front-left corner"));
        // Axis runs wall to wall through the seat.
        let on_edge = |x: f32, y: f32| {
            x.abs() < 1e-4
                || y.abs() < 1e-4
                || (x - room.width as f32).abs() < 1e-4
                || (y - room.length as f32).abs() < 1e-4
        };
        assert!(on_edge(o.axis.0, o.axis.1) && on_edge(o.axis.2, o.axis.3));

        // Front-wall layout: drag the pair behind the seat and the seat turns around.
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let seat_y = lay.seat.y;
        apply_item_move(&mut lay, 2, 3.2, seat_y + 1.5, true);
        assert!((lay.speakers[0].pos.x - (2.0 * lay.seat.x - 3.2)).abs() < 1e-9);
        assert!((lay.speakers[0].pos.y - (seat_y + 1.5)).abs() < 1e-9);
        assert!(build_items(&lay, None)[0].angle.abs() < 1e-3);
        assert_eq!(orientation_of(&lay).anchor, Anchor::BackWall);
    }

    #[test]
    fn angle_convention_matches_contract() {
        // 0 = toward back wall (+y), 90 = right (+x), -90 = left (-x), 180 = front (-y).
        assert!((facing_angle_deg(0.0, 0.0, 0.0, 1.0) - 0.0).abs() < 1e-4);
        assert!((facing_angle_deg(0.0, 0.0, 1.0, 0.0) - 90.0).abs() < 1e-4);
        assert!((facing_angle_deg(0.0, 0.0, -1.0, 0.0) + 90.0).abs() < 1e-4);
        assert!((facing_angle_deg(0.0, 0.0, 0.0, -1.0).abs() - 180.0).abs() < 1e-4);
        // Left speaker at (1, 1) facing seat at (2, 2) -> +45° (down-right).
        assert!((facing_angle_deg(1.0, 1.0, 2.0, 2.0) - 45.0).abs() < 1e-4);
        // Right speaker at (3, 1) facing seat at (2, 2) -> -45° (down-left).
        assert!((facing_angle_deg(3.0, 1.0, 2.0, 2.0) + 45.0).abs() < 1e-4);
    }

    #[test]
    fn speaker_naming_and_sub_colours() {
        let sp = vec![
            PlannedSpeaker::new(Role::Left, Point3::default()),
            PlannedSpeaker::new(Role::Sub, Point3::default()),
            PlannedSpeaker::new(Role::Sub, Point3::default()),
        ];
        assert_eq!(speaker_name(&sp, 0), "Left speaker");
        assert_eq!(speaker_name(&sp, 1), "Subwoofer 1");
        assert_eq!(speaker_name(&sp, 2), "Subwoofer 2");
        assert_ne!(speaker_color(&sp, 1), speaker_color(&sp, 2));
    }

    #[test]
    fn undo_redo_stack_cap_and_branching() {
        let mut s = UndoStack::new(3);
        assert!(!s.can_undo() && !s.can_redo());
        s.push(1);
        s.push(2);
        s.push(3);
        s.push(4); // evicts 1
        assert_eq!(s.undo(5), Some(4));
        assert_eq!(s.undo(4), Some(3));
        assert_eq!(s.undo(3), Some(2));
        assert_eq!(s.undo(2), None);
        assert!(s.can_redo());
        assert_eq!(s.redo(2), Some(3));
        // New edit clears redo stack.
        s.push(3);
        assert!(!s.can_redo());
    }

    #[test]
    fn parse_dims_keeps_untouched_fields_exact_and_layout_files_round_trip() {
        let cur = RoomDims::new(4.4987, 6.0, 2.6);
        units::set_imperial(false);
        assert_eq!(parse_room_dims("4.50", " 6.5 m ", "2,6", cur), Some(RoomDims::new(4.4987, 6.5, 2.6)));
        // Ceiling toggle + sloped/gable edits keep room valid and normalize.
        let sloped = apply_ceiling_edit(cur, 1, SlopeWall::Back.index() as i32, "3.4").unwrap();
        assert!(!sloped.is_flat() && room_summary(sloped).contains("sloped"));
        let gable = apply_ceiling_edit(sloped, 2, RidgeAxis::FrontToBack.index() as i32, "3.6").unwrap();
        assert!(matches!(gable.ceiling, Ceiling::Gable { .. }) && room_summary(gable).contains("gable"));
        let flat = apply_ceiling_edit(gable, 0, 0, "").unwrap();
        assert!(flat.is_flat());
        assert_eq!(parse_room_dims("0.5", "6.0", "2.6", cur), None);
        assert_eq!(parse_room_dims("abc", "6.0", "2.6", cur), None);

        // A layout survives export → import, pins and cabinet sizes included.
        let mut l = sample_layout();
        l.seat_pinned = true;
        l.speakers[1].pinned = true;
        l.speakers[2].cabinet_m = 0.5;
        let json = serde_json::to_string(&LayoutFile::new(l.clone())).unwrap();
        assert_eq!(LayoutFile::parse(&json).unwrap(), l);
        // The app's own planner.json imports too; junk does not.
        let saved = serde_json::to_string(&SavedPlanner { layout: l.clone(), ..SavedPlanner::default() }).unwrap();
        assert_eq!(LayoutFile::parse(&saved).unwrap().room, l.room);
        assert!(LayoutFile::parse("{}").is_err());
        assert!(LayoutFile::parse("not json").is_err());
    }

    #[test]
    fn saved_planner_json_round_trip() {
        let orig = SavedPlanner {
            layout: sample_layout(),
            map_mode: 2,
            map_freq: 63.5,
            mirror_lock: false,
            show_reflections: true,
            show_ceiling: true,
            area_index: 2,
            eq_index: 1,
            show_intro: false,
            map_modes_version: 1,
        };
        let json = serde_json::to_string_pretty(&orig).unwrap();
        let back: SavedPlanner = serde_json::from_str(&json).unwrap();
        assert_eq!(back, orig);
    }

    #[test]
    fn near_suggestion_picks_best_within_radius() {
        // 10×10 grid in a 5×5 m room (0.5 m cells).
        let room = RoomDims::new(5.0, 5.0, 2.5);
        let mut values = vec![0.60; 100];
        // Cell (5, 5) centre = (2.75, 2.75) is 0.5 m from (2.25, 2.75), +10 pts better.
        values[5 * 10 + 5] = 0.70;
        // Cell (9, 9) centre = (4.75, 4.75) is far (> 0.8 m), even better, must be ignored.
        values[9 * 10 + 9] = 0.99;
        let hm = Heatmap {
            kind: MapKind::Seat,
            nx: 10,
            ny: 10,
            values,
            phase: None,
            best: Some((4.75, 4.75)),
            current: Some(0.60),
        };
        let (sx, sy, pts) = find_near_suggestion(&hm, room, 2.25, 2.75, |_, _| true).unwrap();
        // A better cell the item can't go to is not suggested.
        assert!(find_near_suggestion(&hm, room, 2.25, 2.75, |x, _| x < 2.5).is_none());
        assert!((sx - 2.75).abs() < 1e-9);
        assert!((sy - 2.75).abs() < 1e-9);
        assert_eq!(pts, 10);
    }

    #[test]
    fn heatmap_dependency_and_effective_map_kind() {
        let l = sample_layout();
        // Seat map: seat drag doesn't invalidate, speaker drag does.
        assert!(!heatmap_depends_on_item(MapKind::Seat, 0, &l));
        assert!(heatmap_depends_on_item(MapKind::Seat, 1, &l));
        // Frequency map: seat drag doesn't invalidate, speaker drag does.
        assert!(!heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 0, &l));
        assert!(heatmap_depends_on_item(MapKind::Frequency { hz: 50.0 }, 1, &l));
        // Speaker map for Left (index 0) with mirror=true: dragging Left (1) or Right (2) doesn't
        // invalidate, dragging seat (0) or Sub (3) does.
        let sp_map = MapKind::Speaker { index: 0, mirror: true };
        assert!(heatmap_depends_on_item(sp_map, 0, &l));
        assert!(!heatmap_depends_on_item(sp_map, 1, &l));
        assert!(!heatmap_depends_on_item(sp_map, 2, &l));
        assert!(heatmap_depends_on_item(sp_map, 3, &l));
        // Effective map kind falls back to first non-sub speaker when seat or nothing is selected.
        assert_eq!(effective_map_kind(&l, 1, None, true, 45.0), Some(MapKind::Speaker { index: 0, mirror: true }));
        assert_eq!(effective_map_kind(&l, 1, Some(0), false, 45.0), Some(MapKind::Speaker { index: 0, mirror: false }));
        assert_eq!(effective_map_kind(&l, 1, Some(3), true, 45.0), Some(MapKind::Speaker { index: 2, mirror: true }));
        assert_eq!(effective_map_kind(&l, MAP_OFF, Some(1), true, 45.0), None);
    }

    #[test]
    fn mirror_move_and_seat_move_behaviour() {
        let mut l = sample_layout();
        // Move Left (item 1) with mirror lock on -> Right (item 2) mirrors about seat.x = 2.25.
        apply_item_move(&mut l, 1, 1.25, 1.1, true);
        assert!((l.speakers[0].pos.x - 1.25).abs() < 1e-9);
        assert!((l.speakers[0].pos.y - 1.1).abs() < 1e-9);
        assert!((l.speakers[1].pos.x - 3.25).abs() < 1e-9);
        assert!((l.speakers[1].pos.y - 1.1).abs() < 1e-9);
        // Moving the seat keeps speaker positions unchanged even with mirror lock on.
        let before_l = l.speakers[0].pos;
        let before_r = l.speakers[1].pos;
        apply_item_move(&mut l, 0, 2.6, 3.8, true);
        assert_eq!(l.speakers[0].pos, before_l);
        assert_eq!(l.speakers[1].pos, before_r);
    }

    #[test]
    fn clarity_map_mode_migration_and_rendering() {
        // Files from before the Clarity map: mode 3 was Off.
        let mut old: SavedPlanner = serde_json::from_str(r#"{"map_mode": 3}"#).unwrap();
        old.sanitize();
        assert_eq!(old.map_mode, MAP_OFF);
        let mut new: SavedPlanner = serde_json::from_str(r#"{"map_mode": 3, "map_modes_version": 1}"#).unwrap();
        new.sanitize();
        assert_eq!(new.map_mode, MAP_CLARITY);

        let mut layout = sample_layout();
        assert_eq!(effective_map_kind(&layout, MAP_CLARITY, None, true, 45.0), Some(MapKind::Clarity));
        assert_eq!(effective_map_kind(&layout, MAP_OFF, None, true, 45.0), None);
        assert!(heatmap_depends_on_item(MapKind::Clarity, 0, &layout));
        let hm = heatmap(&layout, MapKind::Clarity, 6.0, &AtomicBool::new(false)).unwrap();
        assert!(hm.best.is_none() && hm.current.is_some_and(f64::is_finite));
        let rendered = render_heatmap(&hm, false);
        assert!(rendered.ramp.has_data);
        assert!(clarity_db(rendered.ramp.lo) < clarity_db(rendered.ramp.hi));
        assert!((clarity_db(clarity_q(2.5)) - 2.5).abs() < 1e-12);
        // Only a subwoofer: nothing to map.
        layout.speakers.retain(|s| s.role.is_sub());
        assert_eq!(effective_map_kind(&layout, MAP_CLARITY, None, true, 45.0), None);
    }

    #[test]
    fn acoustics_card_guides_and_furniture_height() {
        let mut layout = sample_layout();
        let (s, r) = (layout.speakers[0].pos, layout.seat);
        // A tall cabinet between the first speaker and the seat.
        let mut cab = RoomObject::new(ObjectKind::Cabinet, 0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
        cab.h = 1.8;
        layout.objects.push(cab);
        let a = acoustics::simulate(&layout, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
        let patch = build_acoustics_patch(&layout, &a);
        assert!(!patch.empty);
        assert_eq!(patch.bands.len(), NB);
        assert!(patch.rt_scale >= patch.bands.iter().map(|b| b.rt).fold(0.0, f32::max));
        assert!(patch.echo.starts_with("M "), "{}", &patch.echo[..patch.echo.len().min(40)]);
        assert!(!patch.reflections.is_empty() && patch.reflections.len() <= 5);
        assert!(patch.tips.iter().any(|t| t.kind == 2 && t.text.contains("cabinet")));
        let (guides, markers) = build_acoustic_guides(&layout, &a);
        assert!(guides.iter().any(|g| g.label.contains("blocked by the cabinet")), "a red line for the shadow");
        assert!(markers.iter().all(|m| m.kind == 3));
        assert_eq!(signed_db(-3.6), "−4");
        assert_eq!(signed_db(2.2), "+2");

        // The selection card of furniture carries its height; a rug's doesn't.
        let k = layout.objects.len() - 1;
        let card = build_selection_card(&layout, &analyze(&layout), Some(object_item(&layout, k)));
        assert_eq!(card.height, units::field(1.8));
        assert!(card.detail.contains("open window"));
        layout.objects.push(RoomObject::new(ObjectKind::Rug, 2.25, 2.5));
        let rug = layout.objects.len() - 1;
        assert_eq!(build_selection_card(&layout, &analyze(&layout), Some(object_item(&layout, rug))).height, "");
    }

    #[test]
    fn verdict_scores_and_selection_card() {
        assert_eq!(verdict_text(85.0), "Excellent placement");
        assert_eq!(verdict_text(70.0), "Good placement");
        assert_eq!(verdict_text(55.0), "Could be better");
        assert_eq!(verdict_text(40.0), "Needs work");

        let mut l = sample_layout();
        let a = analyze(&l);
        l.area = 0;
        let rows_single = build_scores(&l, &a);
        assert_eq!(rows_single.len(), 3);
        l.area = 1;
        let rows_multi = build_scores(&l, &a);
        assert_eq!(rows_multi.len(), 4);
        assert_eq!(rows_multi[1].label.as_str(), "Seat-to-seat");

        units::set_imperial(false);
        let card = build_selection_card(&l, &a, Some(0));
        assert_eq!(card.title, "Listening seat");
        assert!(!card.removable);
        assert!(card.detail.contains("from the front wall"));
        assert!(card.reference.contains("ears"));
        assert_eq!(card.x, units::field(l.seat.x));
        assert!(card.depth.is_empty());

        let card = build_selection_card(&l, &a, Some(1));
        assert_eq!(card.title, "Left speaker");
        assert!(card.removable);
        assert!(card.detail.contains("to your ears"));
        assert!(card.detail.contains("Back of the cabinet"));
        assert!(card.detail.contains("Boundary dip") && card.detail.contains("floor bounce"));
        assert!(card.reference.contains("front panel"));
        assert_eq!(card.depth, units::field(sph_core::planner::MAIN_DEPTH_M));
    }

    #[test]
    fn atomic_save_to_disk_round_trip() {
        let dir = std::env::temp_dir().join(format!("sph-planner-test-{}", std::process::id()));
        let path = dir.join("planner.json");
        let orig = SavedPlanner {
            layout: sample_layout(),
            map_mode: 1,
            map_freq: 52.0,
            mirror_lock: true,
            show_reflections: false,
            show_ceiling: false,
            area_index: 1,
            eq_index: 2,
            show_intro: false,
            map_modes_version: 1,
        };
        orig.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let back: SavedPlanner = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, orig);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_engine_analysis_heatmaps_and_wave_speed() {
        let layout = Layout::preset(living_room_dims(), LayoutPreset::StereoSub);
        let a = analyze(&layout);
        assert!(!a.curve.is_empty());
        assert!(!a.modes.is_empty());
        assert!(!curve_path(&a.curve).is_empty());

        let items = build_items(&layout, Some(1));
        assert_eq!(items.len(), 1 + layout.speakers.len());
        assert_eq!(items[0].kind, 0);
        assert_eq!(items[0].angle, 180.0);
        assert!(items[1].selected);
        assert!(items[1].mirrored);

        let cancel = AtomicBool::new(false);
        for kind in [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Frequency { hz: 45.0 }] {
            let hm = heatmap(&layout, kind, 10.0, &cancel).expect("heatmap completes");
            let rendered = render_heatmap(&hm, false);
            assert!(rendered.ramp.has_data);
            let (guides, markers, actions) = build_guides_and_markers(&layout, &a, Some(1), true, Some(&hm));
            assert_eq!(markers.len(), actions.len());
            assert!(!guides.is_empty());
            if let Some(wave) = rendered.wave {
                let t0 = Instant::now();
                let _frame = render_wave_frame(&wave, 0.3, false);
                let dt = t0.elapsed();
                assert!(dt < Duration::from_millis(50), "wave frame took {dt:?}");
            }
        }
    }

    #[test]
    fn ceiling_angle_parsing_contours_and_descriptions() {
        units::set_imperial(false);
        assert_eq!(parse_angle_deg("13.1"), Some(13.1));
        assert_eq!(parse_angle_deg(" 22,5° "), Some(22.5));
        assert_eq!(parse_angle_deg("30 deg"), Some(30.0));
        assert_eq!(parse_angle_deg("-1"), None);
        assert_eq!(parse_angle_deg("80"), None);
        assert_eq!(parse_angle_deg("nope"), None);

        let flat = RoomDims::new(4.5, 6.0, 2.6);
        assert!(build_ceiling_contours(flat).is_empty());
        assert_eq!(ceiling_low_zone_frac(flat), 0.0);

        // Slanted attic: 1.4 m at Front wall → 3.4 m at Back wall (6 m long).
        let sl = RoomDims::slanted(4.5, 6.0, 1.4, 3.4, SlopeWall::Back);
        assert!((ceiling_low_zone_frac(sl) - 0.3).abs() < 1e-4);
        let contours = build_ceiling_contours(sl);
        assert!(!contours.is_empty());
        assert!(contours.iter().any(|c| c.low_headroom && c.label.contains("headroom")));
        let desc = ceiling_descriptions(sl);
        assert!(desc.measure_hint.contains("Front") && desc.measure_hint.contains("Back"));
        assert!(desc.pitch_tip.contains("grade") && desc.pitch_tip.contains(":12"));

        // Symmetric gable produces pairs of mirrored contours on both sides of the ridge.
        let gb = RoomDims::gable(5.0, 6.0, 1.5, 3.5, RidgeAxis::FrontToBack);
        let gcontours = build_ceiling_contours(gb);
        assert!(gcontours.len() >= 2 && gcontours.len().is_multiple_of(2));
        assert!(gcontours.iter().any(|c| c.low_headroom));

        // Selection card shows overhead ceiling height in non-flat rooms.
        let mut l = sample_layout();
        l.room = sl;
        let a = analyze(&l);
        let seat_card = build_selection_card(&l, &a, Some(0));
        assert!(seat_card.detail.contains("Ceiling above ears:"));
        let sp_card = build_selection_card(&l, &a, Some(1));
        assert!(sp_card.detail.contains("Ceiling above:"));
    }

    #[test]
    fn l_u_shapes_and_attic_ui_helpers_and_persistence() {
        units::set_imperial(false);
        let base = RoomDims::new(5.0, 6.0, 2.6);

        // Switch Rect -> L-Shape -> U-Shape -> Rect while keeping ceiling intact.
        let attic = apply_ceiling_edit(base, 3, 0, "2.8").unwrap();
        assert!(matches!(attic.ceiling, Ceiling::DoubleGable { .. }));
        assert!(room_summary(attic).contains("attic"));
        let acontours = build_ceiling_contours(attic);
        assert!(acontours.len() >= 4 && acontours.len().is_multiple_of(4));
        assert!(ceiling_descriptions(attic).measure_hint.contains("4-way gable"));

        let l_attic = apply_shape_edit(attic, 1, CutoutCorner::BackRight.index() as i32, "", "").unwrap();
        assert!(matches!(l_attic.footprint, Footprint::LShape { .. }));
        assert!(matches!(l_attic.ceiling, Ceiling::DoubleGable { .. }));
        assert!(room_summary(l_attic).starts_with("L-shape"));
        assert!(room_summary(l_attic).contains("attic"));

        let l_resized = apply_cutout_resize(l_attic, 1.8, 2.2, 0.0).unwrap();
        assert_eq!(shape_ui_state(l_resized).0, 1);
        assert!((shape_ui_state(l_resized).2 - 1.8).abs() < 1e-9);
        assert!((shape_ui_state(l_resized).3 - 2.2).abs() < 1e-9);

        let u_attic = apply_shape_edit(l_resized, 2, SlopeWall::Back.index() as i32, "", "").unwrap();
        assert!(matches!(u_attic.footprint, Footprint::UShape { .. }));
        assert!(matches!(u_attic.ceiling, Ceiling::DoubleGable { .. }));
        assert!(room_summary(u_attic).starts_with("U-shape"));

        // Dragging an item into the cutout clamps smoothly inside the U-shape.
        let mut lay = Layout::preset(u_attic, LayoutPreset::Stereo);
        apply_item_move(&mut lay, 0, 2.5, 5.6, true);
        assert!(u_attic.contains_xy(lay.seat.x, lay.seat.y));

        // JSON persistence round-trips both L/U footprint and DoubleGable ceiling.
        let saved = SavedPlanner { layout: lay.clone(), ..SavedPlanner::default() };
        let json = serde_json::to_string_pretty(&saved).unwrap();
        let mut back: SavedPlanner = serde_json::from_str(&json).unwrap();
        back.sanitize();
        assert_eq!(back.layout.room, u_attic);
    }

    #[test]
    fn occluded_speaker_shows_blocked_score_detail_and_red_guide() {
        units::set_imperial(false);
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

        let a = analyze(&lay);
        let rows = build_scores(&lay, &a);
        let img = rows.iter().find(|r| r.label == "Stereo image").unwrap();
        assert_eq!(img.value, 0.0);
        assert!(img.detail.contains("Left blocked by wall"), "got detail: {}", img.detail);

        let (guides, _, _) = build_guides_and_markers(&lay, &a, None, true, None);
        let red = color_rgb(QUALITY_LO);
        assert!(
            guides.iter().any(|g| g.kind == 1 && g.color == red && g.label.contains("blocked")),
            "blocked L leg must be red with blocked label"
        );
        assert!(
            guides.iter().any(|g| g.kind == 1 && g.color != red && !g.label.contains("blocked")),
            "unblocked R leg should not be marked blocked"
        );
    }
}
