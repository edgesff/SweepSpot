//! Signal-chain integrity: is the playback → room → mic path linear and time-invariant?
//!
//! Every comparison this app makes assumes the chain does not change its own response. Common
//! things that break that, silently:
//!
//! - **Loudness compensation** (Windows "Loudness Equalization", AV-receiver "Dynamic EQ",
//!   TV "night mode"): bass and treble are boosted more at low volume. Measure at two volumes
//!   and you get two different "rooms".
//! - **Compressors, limiters, AGC** (Bluetooth speakers, "smart" speakers, sound bars, the
//!   microphone's own automatic gain): the level does not follow the input.
//! - **Room correction left on** (Dirac, Audyssey, Trueplay, the speaker's own room EQ):
//!   placement is judged through a filter that will change when it is re-run.
//! - **Distortion**: a speaker near its limits produces harmonics that read as response.
//!
//! A *chain check* plays the reference sweep again 10 and 20 dB quieter ([`crate::plan`]).
//! A linear chain gives the same, level-normalised response every time.

use crate::analysis::{Measurement, ThdPoint};
use crate::calibration::Calibration;
use crate::response::{band_mean_db, log_grid, Spectrum};

/// Normalised response change between probes that counts as a problem, dB.
pub const SHAPE_LIMIT_DB: f64 = 1.0;
pub const LEVEL_LIMIT_DB: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeResult {
    /// Probe level relative to the measurement level, dB.
    pub gain_db: f64,
    /// Level of the (gain-compensated) probe minus the reference, 300 Hz–3 kHz, dB.
    /// 0 for a linear chain; positive = something turned quiet sounds up (AGC, compressor).
    pub level_error_db: f64,
    /// Bass (30–120 Hz) relative to the midrange, probe minus reference, dB. Positive =
    /// bass boosted at the lower level (loudness compensation / Dynamic EQ).
    pub bass_tilt_db: f64,
    /// Treble (6–14 kHz) relative to the midrange, probe minus reference, dB.
    pub treble_tilt_db: f64,
    /// RMS of the remaining shape difference, 1/6 octave, 40 Hz–12 kHz, dB.
    pub shape_rms_db: f64,
    /// SNR of the probe (lower probes are noisier: allow for it).
    pub snr_db: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChainReport {
    pub probes: Vec<ProbeResult>,
    /// Highest THD at or below 100 Hz and above, percent (only points above the noise).
    pub thd_bass: Option<ThdPoint>,
    pub thd_mid: Option<ThdPoint>,
    /// Plain-language verdicts; empty when everything is fine.
    pub problems: Vec<String>,
    pub ok: bool,
}

/// Evaluate a chain-check measurement (reference speaker + probes).
pub fn evaluate(m: &Measurement, cal: Option<&Calibration>) -> Option<ChainReport> {
    let reference = m.capture(m.reference_channel)?;
    let grid = log_grid(30.0, 14_000.0, 160);
    let curve = |ir: &[f64]| Spectrum::from_ir(ir, m.fs, 32_768).smoothed_db(&grid, 6.0, cal);
    let base = curve(&reference.ir);
    let band = |c: &[f64], lo, hi| band_mean_db(&grid, c, lo, hi).unwrap_or(0.0);
    let mut probes = Vec::new();
    for p in &m.probes {
        let y = curve(&p.capture.ir);
        let d: Vec<f64> = y.iter().zip(&base).map(|(a, b)| a - b).collect();
        let mid = band(&d, 300.0, 3_000.0);
        let bass = band(&d, 30.0, 120.0) - mid;
        let treble = band(&d, 6_000.0, 14_000.0) - mid;
        let sel: Vec<f64> =
            grid.iter().zip(&d).filter(|(f, _)| **f >= 40.0 && **f <= 12_000.0).map(|(_, v)| v - mid).collect();
        let shape = (sel.iter().map(|v| v * v).sum::<f64>() / sel.len().max(1) as f64).sqrt();
        probes.push(ProbeResult {
            gain_db: p.gain_db,
            level_error_db: mid,
            bass_tilt_db: bass,
            treble_tilt_db: treble,
            shape_rms_db: shape,
            snr_db: p.capture.snr_db,
        });
    }
    let worst = |lo: f64, hi: f64| {
        m.thd
            .iter()
            .filter(|t| t.freq_hz >= lo && t.freq_hz < hi && !t.noise_limited)
            .max_by(|a, b| a.percent.total_cmp(&b.percent))
            .copied()
    };
    let thd_bass = worst(0.0, 101.0);
    let thd_mid = worst(101.0, 1e9);

    let mut problems = Vec::new();
    // Allow for noise: low-SNR probes get looser limits.
    let allow = |snr: f64| 1.0 + ((40.0 - snr) / 10.0).max(0.0);
    if let Some(p) = probes
        .iter()
        .filter(|p| p.bass_tilt_db.abs() > SHAPE_LIMIT_DB * allow(p.snr_db))
        .max_by(|a, b| a.bass_tilt_db.abs().total_cmp(&b.bass_tilt_db.abs()))
    {
        problems.push(if p.bass_tilt_db > 0.0 {
            format!(
                "At {:.0} dB lower volume the bass is {:.1} dB louder relative to the midrange: loudness \
                 compensation is active (Windows \u{201c}Loudness Equalization\u{201d}, an AV receiver's \
                 \u{201c}Dynamic EQ\u{201d}, a TV's night mode). Turn it off while measuring, or every volume \
                 change will look like a different room.",
                -p.gain_db, p.bass_tilt_db
            )
        } else {
            format!(
                "At {:.0} dB lower volume the bass is {:.1} dB weaker relative to the midrange: something in \
                 the chain changes the bass with level (bass limiter, dynamic processing).",
                -p.gain_db, -p.bass_tilt_db
            )
        });
    }
    if let Some(p) = probes.iter().find(|p| p.level_error_db.abs() > LEVEL_LIMIT_DB * allow(p.snr_db)) {
        problems.push(format!(
            "The level does not follow the signal: {:.0} dB quieter in came out {:.0} dB quieter ({:+.1} dB off). \
             A compressor, limiter or automatic gain is active — often the microphone's own AGC (Windows: \
             Sound settings → the mic → Properties → turn off enhancements / automatic gain) or a Bluetooth or \
             smart speaker's processing.",
            -p.gain_db,
            -p.gain_db + p.level_error_db,
            p.level_error_db
        ));
    }
    if let Some(p) = probes.iter().find(|p| p.treble_tilt_db.abs() > 1.5 * allow(p.snr_db)) {
        problems.push(format!(
            "The treble changes with level ({:+.1} dB relative to the midrange at {:.0} dB lower volume): \
             level-dependent processing is active.",
            p.treble_tilt_db, -p.gain_db
        ));
    }
    if problems.is_empty() {
        if let Some(p) = probes.iter().find(|p| p.shape_rms_db > 1.5 * allow(p.snr_db)) {
            problems.push(format!(
                "The response changes with level ({:.1} dB RMS at {:.0} dB lower volume): dynamic processing \
                 somewhere in the chain.",
                p.shape_rms_db, -p.gain_db
            ));
        }
    }
    if let Some(t) = thd_bass.filter(|t| t.percent >= 10.0) {
        problems.push(format!(
            "Distortion {:.0} % at {:.0} Hz: the speaker (or amplifier) is near its limits at this volume. \
             Measure a few dB quieter.",
            t.percent, t.freq_hz
        ));
    }
    if let Some(t) = thd_mid.filter(|t| t.percent >= 3.0) {
        problems.push(format!(
            "Distortion {:.1} % at {:.0} Hz: unusually high for the midrange — check for clipping in the \
             playback chain (software volume above 100 %, a boosted EQ).",
            t.percent, t.freq_hz
        ));
    }
    let ok = problems.is_empty();
    Some(ChainReport { probes, thd_bass, thd_mid, problems, ok })
}

/// Warnings from device names alone (no measurement needed).
pub fn device_warnings(output_name: &str, input_name: &str) -> Vec<String> {
    let o = output_name.to_lowercase();
    let i = input_name.to_lowercase();
    let mut w = Vec::new();
    let bt = ["bluetooth", "hands-free", "handsfree", "airpods", " bt ", "a2dp", "headset"];
    if bt.iter().any(|k| o.contains(k)) {
        w.push(
            "The output looks like a Bluetooth device. Bluetooth adds a long, variable delay and often \
             compression; timing between speakers cannot be measured reliably over it. Use a wired \
             connection if you can."
                .to_string(),
        );
    }
    if bt.iter().any(|k| i.contains(k)) {
        w.push(
            "The microphone looks like a Bluetooth headset mic: those run at 8–16 kHz with heavy processing \
             and cannot measure speakers. Use a measurement microphone (USB or through an interface)."
                .to_string(),
        );
    }
    if ["hdmi", "displayport", "nvidia high definition", "amd high definition"].iter().any(|k| o.contains(k)) {
        w.push(
            "The output is HDMI/DisplayPort: if an AV receiver or TV is attached, turn off its room \
             correction, Dynamic EQ and \u{201c}sound modes\u{201d} while measuring (use Direct / Pure / \
             Stereo), and set the speakers to \u{201c}large\u{201d} to judge their own bass."
                .to_string(),
        );
    }
    if ["webcam", "camera", "array", "realtek", "built-in", "internal"].iter().any(|k| i.contains(k))
        && !["umik", "minidsp", "dayton", "imm-6", "ecm8000", "behringer", "xlr", "focusrite", "scarlett"]
            .iter()
            .any(|k| i.contains(k))
    {
        w.push(
            "The microphone looks like a built-in, webcam or array mic. Those have strong, unknown \
             frequency responses and noise suppression; results will be rough. A measurement microphone \
             with a calibration file is much better."
                .to_string(),
        );
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_name_heuristics() {
        assert!(device_warnings("Speakers (Realtek(R) Audio)", "Microphone (UMIK-1)").is_empty());
        assert_eq!(device_warnings("Headphones (WH-1000XM4 Hands-Free)", "UMIK-1").len(), 1);
        assert_eq!(device_warnings("LG TV (NVIDIA High Definition Audio)", "UMIK-1").len(), 1);
        assert_eq!(device_warnings("Speakers", "Microphone Array (Realtek)").len(), 1);
    }
}
