//! Persisted user settings (`settings.json` in the app's folder, see `storage`).

use serde::{Deserialize, Serialize};
use sph_core::channels::Role;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub input_id: Option<String>,
    pub output_id: Option<String>,
    pub calibration_path: Option<PathBuf>,
    pub level_dbfs: f64,
    pub ref_distance: String,
    /// Ticked channels, per output device id.
    pub enabled_channels: BTreeMap<String, Vec<usize>>,
    pub smoothing_index: i32,
    pub view_index: i32,
    pub compare_best: bool,
    /// 0 follow the OS, 1 light, 2 dark.
    pub theme_mode: i32,
    /// Main view: 0 room planner, 1 measure.
    pub app_mode: i32,
    /// Level meter weighting: 0 Z, 1 A, 2 C.
    pub meter_weighting: i32,
    /// User SPL calibration per input device id: offset in dB (dB SPL = RMS dBFS + offset).
    /// Overrides the calibration file's sensitivity for that microphone.
    pub spl_offsets: BTreeMap<String, f64>,
    /// 0 response, 1 ringing (time–frequency).
    pub graph_tab: i32,
    /// 0 off, 1 target curve, 2 preferred range.
    pub target_mode: i32,
    /// Bass shelf of the target curve, dB.
    pub bass_shelf_db: i32,
    pub tf_normalize: bool,
    pub tf_gd_line: bool,
    /// Share of the results height given to the scores (the graph gets the rest).
    pub results_split: f32,
    /// Speaker roles that differ from the default layout, per output device id.
    pub roles: BTreeMap<String, BTreeMap<usize, Role>>,
    /// Timing-reference channel per output device id.
    pub reference: BTreeMap<String, usize>,
    /// Room EQ the user will apply afterwards: 0 none, 1 cuts only, 2 full.
    pub eq_plan: i32,
    /// Mains/sub crossover: 0 already in the chain, 1..=4 → 60/80/100/120 Hz.
    pub crossover_index: i32,
    pub align_subs: bool,
    /// Listening area: 0 the seat, 1 three points, 2 five points.
    pub mic_points_index: i32,
    /// Spacing of the listening-area points: 0 20 cm, 1 30 cm, 2 45 cm.
    pub mic_spacing_index: i32,
    /// Room temperature, °C (text as typed; empty = 20 °C).
    pub temperature: String,
    /// Pause other media players while measuring.
    pub pause_media: bool,
    /// Lengths in feet and inches instead of metres.
    pub imperial: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_id: None,
            output_id: None,
            calibration_path: None,
            level_dbfs: -15.0,
            ref_distance: String::new(),
            enabled_channels: BTreeMap::new(),
            smoothing_index: 2,
            view_index: 0,
            compare_best: true,
            theme_mode: 0,
            app_mode: 0,
            meter_weighting: 2,
            spl_offsets: BTreeMap::new(),
            graph_tab: 0,
            target_mode: 1,
            bass_shelf_db: 4,
            tf_normalize: true,
            tf_gd_line: true,
            results_split: 0.5,
            roles: BTreeMap::new(),
            reference: BTreeMap::new(),
            eq_plan: 0,
            crossover_index: 2,
            align_subs: true,
            mic_points_index: 0,
            mic_spacing_index: 1,
            temperature: String::new(),
            pause_media: true,
            imperial: false,
        }
    }
}

pub const CROSSOVERS: [Option<f64>; 5] = [None, Some(60.0), Some(80.0), Some(100.0), Some(120.0)];
pub const MIC_POINTS: [usize; 3] = [1, 3, 5];
pub const MIC_SPACING_M: [f64; 3] = [0.2, 0.3, 0.45];

impl Settings {
    pub fn crossover_hz(&self) -> Option<f64> {
        CROSSOVERS[self.crossover_index.clamp(0, 4) as usize]
    }

    pub fn mic_points(&self) -> usize {
        MIC_POINTS[self.mic_points_index.clamp(0, 2) as usize]
    }

    pub fn mic_spacing_m(&self) -> f64 {
        MIC_SPACING_M[self.mic_spacing_index.clamp(0, 2) as usize]
    }

    /// Room temperature, °C, if a sensible one was typed.
    pub fn temperature_c(&self) -> Option<f64> {
        self.temperature.trim().replace(',', ".").parse::<f64>().ok().filter(|t| (-10.0..=45.0).contains(t))
    }

    fn path() -> Option<PathBuf> {
        crate::storage::file("settings.json")
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}
