//! Persistence for the Room planner (`planner.json`).

use super::{auto_rules, default_layout, living_room_dims, MAP_OFF};
use serde::{Deserialize, Serialize};
use sph_core::planner::{Layout, SpacingRules, SET_ASIDE_MAX};
use sph_core::room::{Bay, Ceiling, Point3, RoomDims};
use sph_core::score::EqPlan;
use sph_core::sub_config::clamp_crossover_hz;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlanner {
    pub layout: Layout,
    pub map_mode: i32,
    pub map_freq: f64,
    pub mirror_lock: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lr_distance_lock: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub head_distance_lock: bool,
    pub show_reflections: bool,
    pub show_ceiling: bool,
    /// Rays without the reflections off the walls in front of and behind the listener.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_end_reflections: bool,
    pub area_index: i32,
    pub eq_index: i32,
    pub show_intro: bool,
    #[serde(default)]
    pub map_modes_version: u32,
    /// The bay last taken away, which turning the bay on brings back.
    pub last_bay: Option<Bay>,
    /// The settings of Auto-place. Saved only when they are not the usual ones.
    #[serde(default, skip_serializing_if = "are_usual")]
    pub auto_rules: SpacingRules,
}

fn are_usual(rules: &SpacingRules) -> bool {
    *rules == SpacingRules::default()
}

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
            lr_distance_lock: false,
            head_distance_lock: false,
            show_reflections: true,
            show_ceiling: true,
            hide_end_reflections: false,
            show_intro: true,
            map_modes_version: 1,
            last_bay: None,
            auto_rules: SpacingRules::default(),
        }
    }
}

impl SavedPlanner {
    pub(super) fn path() -> Option<PathBuf> {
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

    /// Load `planner.json` when the app starts. A file that cannot be read is kept aside, so the
    /// next save does not overwrite it, and the default room opens; a file that loads is first
    /// copied to `planner.backup.json`, so it holds the room as it was when the last
    /// session began.
    pub(super) fn load_at_startup() -> (Self, Option<UnreadableRoom>) {
        match Self::path() {
            Some(path) => Self::load_at_startup_from(&path),
            None => (Self::sanitized_default(), None),
        }
    }

    pub(super) fn load_at_startup_from(path: &Path) -> (Self, Option<UnreadableRoom>) {
        let parsed = match std::fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Self::sanitized_default(), None),
            Err(_) => None,
            Ok(bytes) => String::from_utf8(bytes).ok().and_then(|raw| serde_json::from_str::<Self>(&raw).ok()),
        };
        if let Some(mut s) = parsed {
            let _ = std::fs::copy(path, sibling(path, "backup"));
            s.sanitize();
            return (s, None);
        }
        // The backup is replaced at the next start, so an unreadable file also keeps it aside.
        let backup = sibling(path, "backup");
        let note = UnreadableRoom {
            kept: keep_numbered(path, path, "unreadable"),
            earlier: if backup.exists() { keep_numbered(&backup, path, "earlier") } else { None },
        };
        (Self::sanitized_default(), Some(note))
    }

    fn sanitized_default() -> Self {
        let mut s = Self::default();
        s.sanitize();
        s
    }

    /// Load either a `planner.json` (`SavedPlanner`) or an exported `.sphroom` layout file.
    pub fn load_from(path: &std::path::Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("could not read planner file {}: {e}", path.display()))?;
        let mut s: Self = match serde_json::from_str::<Self>(&raw) {
            Ok(saved) => saved,
            Err(_) => {
                let layout = super::LayoutFile::parse(&raw)
                    .map_err(|e| format!("invalid planner file {}: {e}", path.display()))?;
                Self { area_index: layout.area as i32, eq_index: layout.eq.index(), layout, ..Self::default() }
            }
        };
        s.sanitize();
        Ok(s)
    }

    pub(super) fn sanitize(&mut self) {
        if !self.layout.room.is_valid() {
            self.layout.room = living_room_dims();
        }
        self.layout.room.width = self.layout.room.width.clamp(1.5, 15.0);
        self.layout.room.length = self.layout.room.length.clamp(1.5, 15.0);
        // A rebuilt ceiling keeps the room's floor shape, wall notches, and bays.
        let orig = self.layout.room;
        let keep = |r: RoomDims| r.with_shape_from(orig).normalized();
        match self.layout.room.ceiling {
            Ceiling::Flat => {
                self.layout.room.height = self.layout.room.height.clamp(1.5, 40.0);
                self.layout.room = self.layout.room.normalized();
            }
            Ceiling::Slanted { high_wall, high_height } => {
                self.layout.room = keep(RoomDims::slanted(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    high_height.clamp(1.5, 40.0),
                    high_wall,
                ));
            }
            Ceiling::Gable { ridge, peak_height } => {
                self.layout.room = keep(RoomDims::gable(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    peak_height.clamp(1.5, 40.0),
                    ridge,
                ));
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let max_run = 0.5 * self.layout.room.width.min(self.layout.room.length);
                self.layout.room = keep(RoomDims::double_gable(
                    self.layout.room.width,
                    self.layout.room.length,
                    self.layout.room.height.clamp(0.5, 40.0),
                    flat_height.clamp(1.5, 40.0),
                    slope_run.clamp(0.05, max_run),
                ));
            }
        }
        if !self.layout.seat.x.is_finite() || !self.layout.seat.y.is_finite() || !self.layout.seat.z.is_finite() {
            self.layout.seat = Point3::new(self.layout.room.width * 0.5, self.layout.room.length * 0.62, 1.1);
        }
        self.layout.speakers.retain(|sp| sp.pos.x.is_finite() && sp.pos.y.is_finite() && sp.pos.z.is_finite());
        for sp in &mut self.layout.speakers {
            sp.sub_tune = sp.sub_tune.clamped();
        }
        self.layout
            .set_aside
            .retain(|s| s.speaker.pos.x.is_finite() && s.speaker.pos.y.is_finite() && s.speaker.pos.z.is_finite());
        self.layout.set_aside.truncate(SET_ASIDE_MAX);
        for s in &mut self.layout.set_aside {
            s.speaker.sub_tune = s.speaker.sub_tune.clamped();
        }
        self.layout.rt60_s = if self.layout.rt60_s.is_finite() { self.layout.rt60_s.clamp(0.05, 5.0) } else { 0.4 };
        if self.last_bay.is_some_and(|b| {
            !b.opening.is_finite()
                || !b.depth.is_finite()
                || !b.front.is_finite()
                || !b.offset.is_finite()
                || !b.head_gap.is_finite()
        }) {
            self.last_bay = None;
        }
        self.auto_rules = auto_rules::sanitized(self.auto_rules);
        self.layout.crossover_hz = clamp_crossover_hz(self.layout.crossover_hz);
        self.layout.prune_unused_names();
        self.layout.clamp_into_room();
        if self.map_modes_version < 1 && self.map_mode == 3 {
            self.map_mode = MAP_OFF;
        }
        self.map_modes_version = 1;
        self.map_mode = self.map_mode.clamp(0, MAP_OFF);
        self.map_freq = if self.map_freq.is_finite() { self.map_freq.clamp(20.0, 200.0) } else { 45.0 };
        self.area_index = self.area_index.clamp(0, 2);
        self.eq_index = self.eq_index.clamp(0, 2);
        self.layout.area = self.area_index as u8;
        for w in &mut self.layout.seat_weights {
            if !w.is_finite() || *w < 0.0 {
                *w = 0.0;
            }
        }
        if self.layout.seat_weights.iter().all(|&w| w <= 1e-9) {
            self.layout.seat_weights = sph_core::seat_weights::DEFAULT_SEAT_WEIGHTS;
        }
        self.layout.eq = EqPlan::from_index(self.eq_index);
        self.layout.bass_shelf_db = if self.layout.bass_shelf_db.is_finite() {
            self.layout.bass_shelf_db.clamp(0.0, 10.0)
        } else {
            sph_core::planner::DEFAULT_BASS_SHELF_DB
        };
        self.layout.rating_limits = self.layout.rating_limits.sanitized();
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let _ = self.save_to(&path);
    }

    pub(super) fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp_os);
        std::fs::write(&tmp, &json)?;
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

/// What became of a `planner.json` that could not be read at start-up.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct UnreadableRoom {
    /// Where the unreadable file was copied (`None`: it could not be copied).
    pub(super) kept: Option<PathBuf>,
    /// Where the backup from an earlier start was copied, if there was one.
    pub(super) earlier: Option<PathBuf>,
}

impl UnreadableRoom {
    /// The message shown when the app opens.
    pub(super) fn message(&self) -> String {
        let mut text = String::from("The default room is open instead.");
        match &self.kept {
            Some(kept) => text += &format!(" The unreadable file was kept unchanged as {}.", kept.display()),
            None => {
                text += " The unreadable file could not be copied aside; it is replaced when the room is next saved."
            }
        }
        if let Some(earlier) = &self.earlier {
            text += &format!(" An earlier copy of the room is kept as {}; Import can open it.", earlier.display());
        }
        text
    }
}

/// `planner.<what>.json` next to `planner.json`.
fn sibling(path: &Path, what: &str) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{stem}.{what}.json"))
}

/// Copy `src` to `planner.<what>.json` next to `planner.json` (`path`), or to
/// `planner.<what>-2.json` and so on when that exists, so no earlier copy is overwritten.
/// Returns where it went.
fn keep_numbered(src: &Path, path: &Path, what: &str) -> Option<PathBuf> {
    let mut src = std::fs::File::open(src).ok()?;
    if !src.metadata().ok()?.is_file() {
        return None;
    }
    for n in 1..1000 {
        let name = if n == 1 { what.to_string() } else { format!("{what}-{n}") };
        let target = sibling(path, &name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut dst) => {
                if std::io::copy(&mut src, &mut dst).is_ok() {
                    return Some(target);
                }
                drop(dst);
                let _ = std::fs::remove_file(&target);
                return None;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}
