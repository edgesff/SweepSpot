//! Sessions on disk: every position, every take, with enough provenance to reproduce the
//! analysis later and to notice when two takes are not comparable.
//!
//! A session is JSON (impulse responses as base64 little-endian f32, ~200 kB per speaker and
//! take). It is autosaved after every change to the app's data directory — atomically (write a
//! temporary file, then rename) with the previous version kept as a backup — so closing the app
//! or a crash never loses measurements. Reports are *not* stored: they are rebuilt from the
//! impulse responses with the session's calibration, so a file always opens with the current
//! analysis and never with stale numbers.

use serde::{Deserialize, Serialize};
use sph_core::analysis::Measurement;
use sph_core::calibration::Calibration;
use sph_core::channels::Role;
use sph_core::room::Geometry;
use sph_core::stereo_sub::StereoSubKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// The format tag and extension keep the app's old name (Speaker Position Helper), so sessions
// saved before the rename still open.
pub const FORMAT: &str = "speaker-position-helper-session";
pub const VERSION: u32 = 1;
pub const EXTENSION: &str = "sphs";

/// Why a take was measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TakeKind {
    /// The first take of a new placement.
    New,
    /// The same placement and mic point again (averages noise, measures repeatability).
    Repeat,
    /// The same placement at another mic point of the listening area.
    Point,
}

/// Where a take came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provenance {
    pub unix_time: u64,
    pub app_version: String,
    pub input_id: String,
    pub input_name: String,
    pub output_id: String,
    pub output_name: String,
    pub level_dbfs: f64,
    /// Fingerprint and summary of the mic calibration active when it was measured.
    pub calibration: Option<(String, String)>,
    pub temperature_c: Option<f64>,
}

impl Provenance {
    pub fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TakeData {
    pub measurement: Measurement,
    pub kind: TakeKind,
    /// Mic point (0 = the seat; see `sph_core::assess::mic_pattern`).
    pub point: usize,
    pub channel_count: usize,
    /// Role of every output channel at the time (index = channel).
    pub roles: Vec<Role>,
    /// Channels the user said they moved since the previous placement (`None` = not said).
    #[serde(default)]
    pub moved: Option<Vec<usize>>,
    /// Distance mic → reference speaker typed by the user for this take, m.
    #[serde(default)]
    pub ref_distance_m: Option<f64>,
    /// Room geometry at the time (the demo knows it exactly; otherwise as entered).
    #[serde(default)]
    pub geometry: Option<Geometry>,
    /// Stereo 2.1 mode used when capturing this take (none, combined 1-pass, or separated 2-pass).
    #[serde(default)]
    pub stereo_sub: StereoSubKind,
    /// Estimated hardware crossover frequency (Hz) for a stereo 2.1 take, if known.
    #[serde(default)]
    pub stereo_sub_crossover_hz: Option<f64>,
    #[serde(default)]
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PositionData {
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub speaker_notes: BTreeMap<usize, String>,
    pub takes: Vec<TakeData>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionFile {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub saved_unix: u64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub next_position: u32,
    /// The calibration every report of this session is built with.
    #[serde(default)]
    pub calibration: Option<Calibration>,
    /// The room as entered (speaker positions of the latest placement).
    #[serde(default)]
    pub geometry: Option<Geometry>,
    pub positions: Vec<PositionData>,
}

impl SessionFile {
    pub fn new(
        positions: Vec<PositionData>,
        next_position: u32,
        calibration: Option<Calibration>,
        geometry: Option<Geometry>,
    ) -> Self {
        Self {
            format: FORMAT.to_string(),
            version: VERSION,
            saved_unix: Provenance::now(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            next_position,
            calibration,
            geometry,
            positions,
        }
    }

    pub fn take_count(&self) -> usize {
        self.positions.iter().map(|p| p.takes.len()).sum()
    }
}

#[derive(Debug)]
pub enum SessionError {
    Io(String),
    Format(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Io(e) => write!(f, "{e}"),
            SessionError::Format(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Write `session` to `path` atomically, keeping the previous file as `<path>.bak`.
pub fn save(path: &Path, session: &SessionFile) -> Result<(), SessionError> {
    let json = serde_json::to_vec(session).map_err(|e| SessionError::Format(e.to_string()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| SessionError::Io(e.to_string()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &json).map_err(|e| SessionError::Io(format!("could not write {}: {e}", tmp.display())))?;
    if path.exists() {
        let _ = std::fs::copy(path, path.with_extension(format!("{EXTENSION}.bak")));
    }
    std::fs::rename(&tmp, path).map_err(|e| SessionError::Io(format!("could not replace {}: {e}", path.display())))
}

/// Read a session file (checks the format tag and version).
pub fn load(path: &Path) -> Result<SessionFile, SessionError> {
    let bytes = std::fs::read(path).map_err(|e| SessionError::Io(format!("could not read {}: {e}", path.display())))?;
    parse(&bytes)
}

pub fn parse(bytes: &[u8]) -> Result<SessionFile, SessionError> {
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
        version: Option<u32>,
    }
    let h: Header =
        serde_json::from_slice(bytes).map_err(|e| SessionError::Format(format!("not a session file ({e})")))?;
    if h.format.as_deref() != Some(FORMAT) {
        return Err(SessionError::Format("not a SweepSpot session".to_string()));
    }
    match h.version {
        Some(v) if v <= VERSION => {}
        Some(v) => {
            return Err(SessionError::Format(format!(
                "this session was saved by a newer version of the app (format {v}); update the app to open it"
            )))
        }
        None => return Err(SessionError::Format("session without a version".to_string())),
    }
    serde_json::from_slice(bytes).map_err(|e| SessionError::Format(format!("damaged session file ({e})")))
}

/// Where the autosave lives. `--demo` runs keep theirs apart, so trying the demo never
/// touches a real session.
pub fn autosave_path(demo: bool) -> Option<PathBuf> {
    let name = if demo { "autosave-demo" } else { "autosave" };
    crate::storage::file(&format!("{name}.{EXTENSION}"))
}

/// Move the autosave aside (when the user starts a new session) so it can still be recovered.
pub fn archive_autosave(demo: bool) {
    if let Some(p) = autosave_path(demo) {
        if p.exists() {
            let _ = std::fs::rename(&p, p.with_extension(format!("previous.{EXTENSION}")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::analysis::SpeakerCapture;

    fn take() -> TakeData {
        let cap = SpeakerCapture {
            channel: 0,
            ir: vec![0.0, 1.0, -0.5, 0.25],
            peak_in_ir: 1.0,
            delay_s: 0.0,
            start_s: -0.03,
            peak_amplitude: 1.0,
            snr_db: 60.0,
        };
        TakeData {
            measurement: Measurement {
                fs: 48_000.0,
                input_rate: 48_000.0,
                reference_channel: 0,
                speakers: vec![cap],
                reference_last: None,
                probes: Vec::new(),
                thd: Vec::new(),
                clock_drift_ppm: 12.0,
                latency_s: 0.1,
                repeatability_db: Some(0.1),
                input_peak_dbfs: -20.0,
            },
            kind: TakeKind::New,
            point: 0,
            channel_count: 2,
            roles: vec![Role::Left, Role::Right],
            moved: Some(vec![0]),
            ref_distance_m: Some(2.5),
            geometry: None,
            stereo_sub: StereoSubKind::None,
            stereo_sub_crossover_hz: None,
            provenance: Provenance { input_name: "UMIK-1".into(), ..Default::default() },
        }
    }

    #[test]
    fn round_trip_and_atomic_save() {
        let s = SessionFile::new(
            vec![PositionData { name: "Position 1".into(), takes: vec![take()], ..Default::default() }],
            2,
            None,
            None,
        );
        let dir = std::env::temp_dir().join(format!("sph-session-test-{}", std::process::id()));
        let path = dir.join(format!("a.{EXTENSION}"));
        save(&path, &s).unwrap();
        save(&path, &s).unwrap(); // second save keeps a backup
        assert!(path.with_extension(format!("{EXTENSION}.bak")).exists());
        let back = load(&path).unwrap();
        assert_eq!(back.positions[0].takes[0].measurement.speakers[0].ir, vec![0.0, 1.0, -0.5, 0.25]);
        assert_eq!(back.positions[0].takes[0].roles, vec![Role::Left, Role::Right]);
        assert_eq!(back.next_position, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_foreign_and_future_files() {
        assert!(parse(b"{\"hello\":1}").is_err());
        let future = format!("{{\"format\":\"{FORMAT}\",\"version\":99,\"positions\":[]}}");
        assert!(parse(future.as_bytes()).unwrap_err().to_string().contains("newer"));
        let ok = format!("{{\"format\":\"{FORMAT}\",\"version\":1,\"positions\":[]}}");
        assert!(parse(ok.as_bytes()).is_ok());
    }
}
