//! Microphone calibration files (miniDSP UMIK-1 / UMIK-2 and generic two-column files).
//!
//! UMIK files look like:
//!
//! ```text
//! "Sens Factor =-1.378dB, SERNO: 7012345"
//! 10.054  -1.8146
//! 10.179  -1.7353
//! ...
//! ```
//!
//! UMIK-2 adds `AGain`, some files have a phase column, and generic files may use `*` or `#`
//! comment lines. Data lines are `frequency  dB  [phase]`, whitespace / comma / semicolon
//! separated. The correction is applied by *subtracting* the file's dB value at each frequency.
//!
//! Note: miniDSP ships a 0° file (mic pointing at the speaker) and a 90° file (mic pointing at
//! the ceiling). For a listening-position measurement of several speakers, use the 90° file
//! with the mic pointing straight up.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("could not read calibration file: {0}")]
    Io(#[from] std::io::Error),
    #[error("no frequency/dB data found in calibration file")]
    NoData,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    /// (frequency Hz, correction dB), sorted by frequency, unique frequencies.
    pub points: Vec<(f64, f64)>,
    /// "Sens Factor" from a UMIK header (dB), if present.
    pub sens_factor_db: Option<f64>,
    /// Serial number from a UMIK header, if present.
    pub serial: Option<String>,
    /// File name (for display).
    pub source_name: String,
}

impl Calibration {
    pub fn load(path: &Path) -> Result<Self, CalibrationError> {
        let bytes = std::fs::read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Self::parse(&text, &name)
    }

    pub fn parse(text: &str, source_name: &str) -> Result<Self, CalibrationError> {
        let mut cal = Calibration { source_name: source_name.to_string(), ..Default::default() };
        for raw in text.lines() {
            let line = raw.trim().trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }
            let is_comment =
                line.starts_with('*') || line.starts_with('"') || line.starts_with('#') || line.starts_with("//");
            if !is_comment {
                if let Some((f, db)) = parse_data_line(line) {
                    if f > 0.0 && f.is_finite() && db.is_finite() {
                        cal.points.push((f, db));
                    }
                    continue;
                }
            }
            cal.parse_header(line);
        }
        if cal.points.is_empty() {
            return Err(CalibrationError::NoData);
        }
        cal.points.sort_by(|a, b| a.0.total_cmp(&b.0));
        cal.points.dedup_by(|a, b| a.0 == b.0);
        Ok(cal)
    }

    fn parse_header(&mut self, line: &str) {
        let lower = line.to_ascii_lowercase();
        if let Some(i) = lower.find("sens factor") {
            let rest = &line[i + "sens factor".len()..];
            let rest = rest.trim_start().trim_start_matches('=').trim_start();
            if let Some(v) = leading_number(rest) {
                self.sens_factor_db = Some(v);
            }
        }
        if let Some(i) = lower.find("serno") {
            let rest = line[i + "serno".len()..].trim_start_matches([':', ' ', '=']);
            let serial: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            if !serial.is_empty() {
                self.serial = Some(serial);
            }
        }
    }

    /// Correction in dB at `f` (log-frequency linear interpolation, held flat beyond the ends).
    pub fn gain_db(&self, f: f64) -> f64 {
        let p = &self.points;
        match p.len() {
            0 => 0.0,
            1 => p[0].1,
            _ => {
                if f <= p[0].0 {
                    return p[0].1;
                }
                if f >= p[p.len() - 1].0 {
                    return p[p.len() - 1].1;
                }
                let i = p.partition_point(|&(pf, _)| pf <= f); // first index with pf > f
                let (f0, g0) = p[i - 1];
                let (f1, g1) = p[i];
                let t = (f.ln() - f0.ln()) / (f1.ln() - f0.ln());
                g0 + (g1 - g0) * t
            }
        }
    }

    /// Stable fingerprint of the correction data (to tell calibrations apart in sessions).
    pub fn fingerprint(&self) -> String {
        let mut bytes = Vec::with_capacity(self.points.len() * 16);
        for (f, db) in &self.points {
            bytes.extend_from_slice(&f.to_le_bytes());
            bytes.extend_from_slice(&db.to_le_bytes());
        }
        crate::codec::fnv1a_hex(&bytes)
    }

    /// Short human-readable summary for the UI.
    pub fn summary(&self) -> String {
        let mut s = self.source_name.clone();
        if let Some(serial) = &self.serial {
            s = format!("{s} (serial {serial})");
        }
        if let (Some(first), Some(last)) = (self.points.first(), self.points.last()) {
            s = format!("{s} · {} pts, {:.0} Hz–{:.0} kHz", self.points.len(), first.0, last.0 / 1000.0);
        }
        s
    }
}

fn parse_data_line(line: &str) -> Option<(f64, f64)> {
    let mut it = line.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|t| !t.is_empty());
    let f = it.next()?.parse::<f64>().ok()?;
    let db = it.next()?.parse::<f64>().ok()?;
    Some((f, db))
}

fn leading_number(s: &str) -> Option<f64> {
    let end = s
        .char_indices()
        .take_while(|&(i, c)| c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    s[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UMIK: &str =
        "\"Sens Factor =-1.378dB, SERNO: 7012345\"\n10.054\t-1.8146\n20.0\t-0.5\n1000\t0.0\n20000\t1.5\n";

    #[test]
    fn parses_umik_header_and_data() {
        let c = Calibration::parse(UMIK, "7012345_90deg.txt").unwrap();
        assert_eq!(c.sens_factor_db, Some(-1.378));
        assert_eq!(c.serial.as_deref(), Some("7012345"));
        assert_eq!(c.points.len(), 4);
        assert!((c.gain_db(1000.0) - 0.0).abs() < 1e-12);
        assert!((c.gain_db(5.0) + 1.8146).abs() < 1e-12);
        assert!((c.gain_db(40_000.0) - 1.5).abs() < 1e-12);
        let mid = c.gain_db((1000.0f64 * 20000.0).sqrt());
        assert!((mid - 0.75).abs() < 1e-9, "{mid}");
    }

    #[test]
    fn parses_umik2_and_comments() {
        let text = "* comment\n\"Sens Factor =.5dB, AGain =18dB, SERNO: 8000123\"\n10,1.0,0.0\n100;2.0\n";
        let c = Calibration::parse(text, "x").unwrap();
        assert_eq!(c.sens_factor_db, Some(0.5));
        assert_eq!(c.serial.as_deref(), Some("8000123"));
        assert_eq!(c.points, vec![(10.0, 1.0), (100.0, 2.0)]);
    }

    #[test]
    fn rejects_empty() {
        assert!(Calibration::parse("hello\n", "x").is_err());
    }
}
