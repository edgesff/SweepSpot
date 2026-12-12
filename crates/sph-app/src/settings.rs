//! Persisted user settings (`settings.json` in the app's folder, see `storage`).

use serde::{Deserialize, Serialize};
use sph_core::channels::Role;
use sph_core::stereo_sub::StereoSubKind;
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
    /// Stereo 2.1 handling per output device id (when a subwoofer is fed from stereo L/R).
    #[serde(default)]
    pub stereo_sub: BTreeMap<String, StereoSubKind>,
    /// Room EQ the user will apply afterwards: 0 none, 1 cuts only, 2 full.
    pub eq_plan: i32,
    /// Legacy mains/sub crossover index (0..=4 → in-chain / 60 / 80 / 100 / 120 Hz).
    /// Kept for backward compatibility with older `settings.json` files.
    pub crossover_index: i32,
    /// Mains/sub crossover frequency in Hz (`Some(0)` = already in the chain, `Some(50..=120)` =
    /// virtual LR24 crossover). `None` falls back to legacy `crossover_index`.
    #[serde(default)]
    pub crossover_hz: Option<i32>,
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
            stereo_sub: BTreeMap::new(),
            eq_plan: 0,
            crossover_index: 2,
            crossover_hz: Some(80),
            align_subs: true,
            mic_points_index: 0,
            mic_spacing_index: 1,
            temperature: String::new(),
            pause_media: true,
            imperial: false,
        }
    }
}

/// Mains/sub crossover choices matching Setup's ComboBox:
/// 0 = already in the chain, 1..=7 = 50 / 60 / 70 / 80 / 90 / 100 / 120 Hz.
pub const CROSSOVERS: [Option<f64>; 8] =
    [None, Some(50.0), Some(60.0), Some(70.0), Some(80.0), Some(90.0), Some(100.0), Some(120.0)];
pub const MIC_POINTS: [usize; 3] = [1, 3, 5];
pub const MIC_SPACING_M: [f64; 3] = [0.2, 0.3, 0.45];

impl Settings {
    /// Index into [`CROSSOVERS`] (and the Setup ComboBox), migrating legacy `crossover_index`
    /// values cleanly when `crossover_hz` is absent.
    pub fn crossover_ui_index(&self) -> i32 {
        if let Some(hz) = self.crossover_hz {
            if hz <= 0 {
                return 0;
            }
            if let Some(i) = Self::index_for_crossover_hz(hz as f64) {
                return i;
            }
            // Snap any custom/unknown Hz to the nearest standard step.
            return CROSSOVERS
                .iter()
                .enumerate()
                .filter_map(|(i, f)| f.map(|v| (i, (v - hz as f64).abs())))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(4, |(i, _)| i as i32);
        }
        match self.crossover_index.clamp(0, 4) {
            0 => 0,
            1 => 2, // 60 Hz
            2 => 4, // 80 Hz
            3 => 6, // 100 Hz
            _ => 7, // 120 Hz
        }
    }

    pub fn set_crossover_ui_index(&mut self, index: i32) {
        let idx = index.clamp(0, (CROSSOVERS.len() - 1) as i32) as usize;
        match CROSSOVERS[idx] {
            None => {
                self.crossover_hz = Some(0);
                self.crossover_index = 0;
            }
            Some(hz) => {
                self.crossover_hz = Some(hz.round() as i32);
                self.crossover_index = match hz.round() as i32 {
                    ..=65 => 1,
                    66..=89 => 2,
                    90..=110 => 3,
                    _ => 4,
                };
            }
        }
    }

    /// UI index for a virtual crossover frequency in Hz (1..=7), if it matches a step in [`CROSSOVERS`].
    pub fn index_for_crossover_hz(hz: f64) -> Option<i32> {
        CROSSOVERS.iter().position(|f| f.is_some_and(|v| (v - hz).abs() < 0.5)).map(|i| i as i32)
    }

    pub fn crossover_hz(&self) -> Option<f64> {
        CROSSOVERS[self.crossover_ui_index() as usize]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_crossover_is_80_hz() {
        let s = Settings::default();
        assert_eq!(s.crossover_ui_index(), 4);
        assert_eq!(s.crossover_hz(), Some(80.0));
    }

    #[test]
    fn migrates_legacy_crossover_index_without_crossover_hz() {
        let cases = [(0, None), (1, Some(60.0)), (2, Some(80.0)), (3, Some(100.0)), (4, Some(120.0))];
        for (legacy, expected) in cases {
            let json = format!(r#"{{"crossover_index": {legacy}}}"#);
            let s: Settings = serde_json::from_str(&json).unwrap();
            assert_eq!(s.crossover_hz(), expected, "legacy {legacy}");
        }
    }

    #[test]
    fn round_trips_all_crossover_steps() {
        for (idx, expected) in CROSSOVERS.iter().enumerate() {
            let mut s = Settings::default();
            s.set_crossover_ui_index(idx as i32);
            let json = serde_json::to_string(&s).unwrap();
            let back: Settings = serde_json::from_str(&json).unwrap();
            assert_eq!(back.crossover_ui_index(), idx as i32);
            assert_eq!(back.crossover_hz(), *expected);
        }
    }

    #[test]
    fn round_trips_stereo_sub_modes() {
        let mut s = Settings::default();
        s.stereo_sub.insert("dev:a".into(), StereoSubKind::Combined);
        s.stereo_sub.insert("dev:b".into(), StereoSubKind::Separated);
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.stereo_sub.get("dev:a"), Some(&StereoSubKind::Combined));
        assert_eq!(back.stereo_sub.get("dev:b"), Some(&StereoSubKind::Separated));
        // Old settings JSON without `stereo_sub` still deserializes cleanly.
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.stereo_sub.is_empty());
    }
}
