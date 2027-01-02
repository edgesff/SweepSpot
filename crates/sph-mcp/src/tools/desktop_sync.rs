//! Bidirectional sync with the SweepSpot desktop app's live data folder
//! (`planner.json`, `settings.json`, `autosave.sphs`, and `hardware-profile.json`).
//!
//! Enables natural-language requests like "I configured the room planner exactly how my room
//! is set up, can we run the tests now?" without asking the user to hunt for file paths.

use crate::hardware::HardwareProfile;
use crate::state::ServerState;
use crate::tools::desktop_settings::{
    build_settings_patch_from_state, parse_settings_patch, write_settings_json_patch,
};
pub use crate::tools::desktop_sync_schema::tool_schema;
use crate::tools::helpers::{opt_bool, opt_str};
use crate::tools::live_reload as mcp_live;
use serde_json::{json, Map, Value};
use sph_core::calibration::Calibration;
use sph_core::layout_file::LayoutFile;
use sph_core::live_reload::{self, LiveReloadCommand, DEFAULT_SESSION_WAIT_MS, DEFAULT_WAIT_MS};
use sph_core::session_file;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PORTABLE_FOLDER: &str = "SweepSpot data";

/// Resolve the SweepSpot desktop app data folder using the exact same lookup order as `sph-app`.
pub fn resolve_desktop_data_dir(state: &ServerState, explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = explicit.filter(|s| !s.trim().is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(env_dir) = std::env::var_os("SWEEPSPOT_DATA_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(env_dir));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(PORTABLE_FOLDER));
        }
    }
    if let Some(proj) = directories::ProjectDirs::from("", "", "SweepSpot") {
        candidates.push(proj.data_dir().to_path_buf());
    }
    if let Some(ref d) = state.config.data_dir {
        candidates.push(d.clone());
    }
    for cand in &candidates {
        if let Some(presence) = live_reload::read_live_app(cand) {
            if presence.data_dir.is_dir() {
                return Some(presence.data_dir);
            }
            return Some(cand.clone());
        }
    }
    for cand in &candidates {
        if has_desktop_files(cand) {
            return Some(cand.clone());
        }
    }
    candidates.into_iter().find(|c| c.is_dir())
}

fn has_desktop_files(dir: &Path) -> bool {
    ["planner.json", "settings.json", "autosave.sphs", "autosave-demo.sphs", "hardware-profile.json"]
        .iter()
        .any(|f| dir.join(f).is_file())
}

pub fn inspect_desktop_state(state: &ServerState, explicit_dir: Option<&str>) -> Value {
    let dir = resolve_desktop_data_dir(state, explicit_dir);
    let file_info = |name: &str| -> Value {
        let Some(ref d) = dir else {
            return json!({ "exists": false });
        };
        let p = d.join(name);
        if !p.is_file() {
            return json!({ "exists": false, "path": p });
        }
        let meta = std::fs::metadata(&p).ok();
        let bytes = meta.as_ref().map(|m| m.len());
        let modified_unix = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        json!({
            "exists": true,
            "path": p,
            "bytes": bytes,
            "modified_unix": modified_unix,
        })
    };
    let app_live = mcp_live::inspect_live_app(dir.as_deref());
    let active_autosave =
        crate::tools::session_sync::autosave_filename(app_live["demo_session"].as_bool().unwrap_or(false));
    json!({
        "found": dir.is_some(),
        "data_dir": dir,
        "app_live": app_live,
        "active_autosave": active_autosave,
        "files": {
            "planner": file_info("planner.json"),
            "settings": file_info("settings.json"),
            "autosave_session": file_info("autosave.sphs"),
            "autosave_demo_session": file_info("autosave-demo.sphs"),
            "hardware_profile": file_info("hardware-profile.json"),
        }
    })
}

pub fn sync_desktop_app_state(state: &mut ServerState, args: &Value) -> Result<Value, String> {
    let action = opt_str(args, "action").ok_or("sync_desktop_app_state requires 'action'")?;
    let explicit_dir = opt_str(args, "data_dir");

    match action {
        "inspect" => Ok(inspect_desktop_state(state, explicit_dir)),
        "pull" => pull_from_desktop(state, args, explicit_dir),
        "push" => push_to_desktop(state, args, explicit_dir),
        "load_file" => mcp_live::load_file_in_desktop(state, args, explicit_dir),
        "show_app" | "open_app" | "navigate" => mcp_live::show_desktop_app(state, args, explicit_dir),
        "capture_ui" => crate::tools::eq_sync::capture_desktop_ui(state, args, explicit_dir),
        other => Err(format!(
            "unknown sync_desktop_app_state action '{other}' (expected inspect, pull, push, load_file, show_app, capture_ui)"
        )),
    }
}

fn pull_from_desktop(state: &mut ServerState, args: &Value, explicit_dir: Option<&str>) -> Result<Value, String> {
    let dir = resolve_desktop_data_dir(state, explicit_dir).ok_or(
        "could not locate SweepSpot desktop data folder automatically; pass 'data_dir' or open SweepSpot once to create it",
    )?;
    let inc_planner = opt_bool(args, "include_planner", true);
    let inc_settings = opt_bool(args, "include_settings", true);
    let inc_session = opt_bool(args, "include_session", state.session.positions.is_empty());
    let inc_hw = opt_bool(args, "include_hardware", true);

    let mut pulled = Vec::new();
    let mut warnings = Vec::new();

    if inc_hw {
        let p = dir.join("hardware-profile.json");
        if p.is_file() {
            match HardwareProfile::load(&p) {
                Ok(hw) => {
                    state.hardware = Some(hw);
                    state.hardware_path = Some(p);
                    pulled.push("hardware_profile");
                }
                Err(e) => warnings.push(format!("hardware-profile.json skipped: {e}")),
            }
        }
    }

    if inc_planner {
        let p = dir.join("planner.json");
        if p.is_file() {
            match LayoutFile::load(&p) {
                Ok(layout) => {
                    state.layout = layout;
                    state.layout_path = Some(p);
                    state.desktop_layout_linked = true;
                    state.desktop_data_dir = Some(dir.clone());
                    state.layout_modified_since_desktop_sync = false;
                    pulled.push("planner");
                }
                Err(e) => warnings.push(format!("planner.json skipped: {e}")),
            }
        }
    }

    let mut settings_summary = Value::Null;
    if inc_settings {
        let p = dir.join("settings.json");
        if p.is_file() {
            match import_desktop_settings(state, &p, &mut warnings) {
                Ok(sum) => {
                    settings_summary = sum;
                    pulled.push("settings");
                }
                Err(e) => warnings.push(format!("settings.json skipped: {e}")),
            }
        }
    }

    let mut pulled_demo = false;
    if inc_session {
        let explicit_demo = args.get("demo_session").and_then(Value::as_bool);
        let prefer_demo = explicit_demo.unwrap_or_else(|| {
            live_reload::read_live_app(&dir).is_some_and(|p| p.demo_session)
                || (state.config.demo_only && !dir.join("autosave.sphs").is_file())
        });
        let primary = dir.join(crate::tools::session_sync::autosave_filename(prefer_demo));
        let (sess_path, used_demo) = if primary.is_file() || explicit_demo.is_some() {
            (primary, prefer_demo)
        } else {
            (dir.join(crate::tools::session_sync::autosave_filename(!prefer_demo)), !prefer_demo)
        };
        if sess_path.is_file() {
            match session_file::load(&sess_path) {
                Ok(sess) => {
                    if state.calibration.is_none() {
                        state.calibration = sess.calibration.clone();
                    }
                    state.session = sess;
                    state.session_path = Some(sess_path);
                    pulled_demo = used_demo;
                    pulled.push(if used_demo { "autosave_demo_session" } else { "autosave_session" });
                }
                Err(e) => {
                    warnings.push(format!("{} skipped: {e}", crate::tools::session_sync::autosave_filename(used_demo)))
                }
            }
        }
    }

    let pulled_eq = if opt_bool(args, "include_eq", false) {
        let eq_sum = crate::tools::eq_sync::pull_eq_from_desktop(state, args, &dir)?;
        if eq_sum.is_some() {
            pulled.push("eq");
        }
        eq_sum
    } else {
        None
    };

    Ok(json!({
        "action": "pull",
        "data_dir": dir,
        "pulled": pulled,
        "warnings": warnings,
        "session_is_demo": pulled_demo,
        "eq": pulled_eq,
        "room": {
            "width_m": state.layout.room.width,
            "length_m": state.layout.room.length,
            "height_m": state.layout.room.height,
            "crossover_hz": state.layout.crossover_hz,
            "seat": state.layout.seat,
            "speakers": state.layout.speakers.iter().enumerate().map(|(i, s)| json!({
                "index": i,
                "role": s.role.name(),
                "x_m": s.pos.x,
                "y_m": s.pos.y,
                "z_m": s.pos.z,
                "disabled": s.disabled,
            })).collect::<Vec<_>>(),
            "objects_count": state.layout.objects.len(),
            "panels_count": state.layout.panels.len(),
        },
        "settings": settings_summary,
        "session_positions": state.session.positions.len(),
        "calibration_loaded": state.active_calibration().map(|c| c.summary()),
    }))
}

fn import_desktop_settings(state: &mut ServerState, path: &Path, warnings: &mut Vec<String>) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let val: Value = serde_json::from_str(raw.trim_start_matches('\u{FEFF}')).map_err(|e| e.to_string())?;

    let input_id = val.get("input_id").and_then(Value::as_str).map(ToOwned::to_owned);
    let output_id = val.get("output_id").and_then(Value::as_str).map(ToOwned::to_owned);
    let cal_path = val.get("calibration_path").and_then(Value::as_str).map(ToOwned::to_owned);
    let crossover_hz = val.get("crossover_hz").and_then(Value::as_f64).filter(|v| *v >= 20.0);
    let level_dbfs = val.get("level_dbfs").and_then(Value::as_f64);

    let channels = output_id.as_deref().and_then(|out| {
        val.get("enabled_channels")
            .and_then(|m| m.get(out))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
    });

    let roles: Option<BTreeMap<String, String>> = output_id.as_deref().and_then(|out| {
        val.get("roles")
            .and_then(|m| m.get(out))
            .and_then(Value::as_object)
            .map(|obj| {
                obj.iter().filter_map(|(k, v)| v.as_str().map(|r| (k.clone(), r.to_ascii_lowercase()))).collect()
            })
            .filter(|m: &BTreeMap<String, String>| !m.is_empty())
    });

    if let Some(ref cp) = cal_path {
        let p = Path::new(cp);
        if p.is_file() {
            match Calibration::load(p) {
                Ok(cal) => {
                    state.calibration = Some(cal);
                    state.calibration_path = Some(p.to_path_buf());
                }
                Err(e) => warnings.push(format!("could not load GUI calibration '{}': {e}", p.display())),
            }
        }
    }

    // Explicit desktop pull updates routing fields present in settings.json while keeping omitted ones.
    let hw = state
        .hardware
        .get_or_insert_with(|| HardwareProfile { name: Some("SweepSpot Desktop Rig".into()), ..Default::default() });
    if let Some(ref v) = input_id {
        hw.routing.input_id = Some(v.clone());
    }
    if let Some(ref v) = output_id {
        hw.routing.output_id = Some(v.clone());
    }
    if let Some(ref v) = cal_path {
        hw.routing.calibration_path = Some(v.clone());
    }
    if let Some(ref v) = channels {
        hw.routing.channels = Some(v.clone());
    }
    if let Some(ref v) = roles {
        hw.routing.roles = Some(v.clone());
    }
    if let Some(v) = crossover_hz {
        hw.default_crossover_hz = Some(v);
    }

    Ok(json!({
        "input_id": input_id,
        "output_id": output_id,
        "calibration_path": cal_path,
        "channels": channels,
        "roles": roles,
        "crossover_hz": crossover_hz,
        "level_dbfs": level_dbfs,
    }))
}

/// Atomically update `planner.json` in `dir` while preserving existing GUI view fields
/// (`map_mode`, `mirror_lock`, `show_reflections`, etc.).
pub fn write_planner_json(dir: &Path, layout: &sph_core::planner::Layout) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create '{}': {e}", dir.display()))?;
    let p = dir.join("planner.json");
    let mut root = if p.is_file() {
        std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(raw.trim_start_matches('\u{FEFF}')).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(Map::new()))
    } else {
        Value::Object(Map::new())
    };
    if let Some(obj) = root.as_object_mut() {
        obj.insert("layout".into(), serde_json::to_value(layout).map_err(|e| e.to_string())?);
        obj.insert("area_index".into(), json!(layout.area as i32));
        obj.insert("eq_index".into(), json!(layout.eq.index()));
        obj.insert("show_intro".into(), json!(false));
    }
    let body = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("write temp planner.json: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename planner.json: {e}")
    })?;
    Ok(p)
}

fn push_to_desktop(state: &mut ServerState, args: &Value, explicit_dir: Option<&str>) -> Result<Value, String> {
    let dir = resolve_desktop_data_dir(state, explicit_dir)
        .or_else(|| explicit_dir.map(PathBuf::from))
        .ok_or("could not locate SweepSpot desktop data folder; pass 'data_dir'")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create '{}': {e}", dir.display()))?;

    let inc_planner = opt_bool(args, "include_planner", true);
    let inc_session = opt_bool(args, "include_session", false);
    let inc_cal = opt_bool(args, "include_calibration", false);
    let inc_hw = opt_bool(args, "include_hardware", false);
    let has_explicit_settings = args.get("settings").is_some_and(|v| !v.is_null());
    let inc_settings = opt_bool(args, "include_settings", has_explicit_settings);
    let mut pushed = Vec::new();

    if inc_planner {
        let p = write_planner_json(&dir, &state.layout)?;
        state.layout_path = Some(p);
        state.desktop_layout_linked = true;
        state.desktop_data_dir = Some(dir.clone());
        state.layout_modified_since_desktop_sync = false;
        pushed.push("planner");
    }

    let live_presence = live_reload::read_live_app(&dir);
    let session_is_demo =
        inc_session && crate::tools::session_sync::resolve_is_demo_session(state, live_presence.as_ref(), args);
    if inc_session {
        let fname = crate::tools::session_sync::autosave_filename(session_is_demo);
        let p = dir.join(fname);
        state.session.saved_unix = session_file::Provenance::now();
        state.session.calibration = state.active_calibration().cloned();
        session_file::save(&p, &state.session).map_err(|e| format!("save {fname}: {e}"))?;
        state.session_path = Some(p);
        pushed.push(if session_is_demo { "autosave_demo_session" } else { "autosave_session" });
    }

    let mut pushed_hw = false;
    if inc_hw {
        if let Some(ref hw) = state.hardware {
            let p = dir.join("hardware-profile.json");
            hw.save(&p)?;
            state.hardware_path = Some(p);
            pushed.push("hardware_profile");
            pushed_hw = true;
        }
    }

    let cal_path = if inc_cal {
        state.calibration_path.as_ref().filter(|p| p.is_file()).map(|p| {
            pushed.push("calibration");
            live_reload::canonical_clean_path(p)
        })
    } else {
        None
    };

    let settings_patch = if inc_settings || has_explicit_settings {
        let mut patch = if opt_bool(args, "include_settings", false) {
            build_settings_patch_from_state(state)
        } else {
            Default::default()
        };
        let default_out =
            patch.output_id.clone().or_else(|| state.hardware.as_ref().and_then(|h| h.routing.output_id.clone()));
        if let Some(explicit) = parse_settings_patch(args, default_out.as_deref())? {
            patch.merge_from(explicit);
        }
        if !patch.is_empty() {
            write_settings_json_patch(&dir, &patch)?;
            pushed.push("settings");
            Some(patch)
        } else {
            None
        }
    } else {
        None
    };

    let want_reload = opt_bool(args, "live_reload", true);
    let default_wait = if inc_session { DEFAULT_SESSION_WAIT_MS } else { DEFAULT_WAIT_MS };
    let wait_ms = mcp_live::wait_ms_from_args_with_default(args, default_wait);
    let wait_for_complete = opt_bool(args, "wait_for_complete", true);
    let outcome = if want_reload && !pushed.is_empty() {
        let cmd = LiveReloadCommand::ReloadDesktopState {
            planner: inc_planner,
            snapshots: false,
            session: inc_session,
            session_is_demo,
            calibration_path: cal_path,
            clear_calibration: false,
            hardware_profile: pushed_hw,
            settings: settings_patch,
            switch_tab: opt_bool(args, "switch_tab", inc_session),
        };
        Some(mcp_live::dispatch_live_reload_with_options(Some(&dir), cmd, wait_ms, wait_for_complete)?)
    } else {
        None
    };

    let (app_running, live_reloaded, in_progress, timed_out, ack, hint) = match outcome {
        Some(o) if o.live_reloaded && o.in_progress => (true, true, true, false, o.ack, o.hint),
        Some(o) if o.live_reloaded => (
            true,
            true,
            false,
            false,
            o.ack,
            format!("Pushed and live-reloaded in the running SweepSpot app ({}).", pushed.join(", ")),
        ),
        Some(o) if !o.app_running => (
            false,
            false,
            false,
            false,
            None,
            "Saved to SweepSpot data folder; open SweepSpot to view the updated layout/session.".into(),
        ),
        Some(o) => (o.app_running, false, false, o.timed_out, o.ack, o.hint),
        None => (
            false,
            false,
            false,
            false,
            None,
            "Saved to SweepSpot data folder (live_reload disabled or nothing pushed).".into(),
        ),
    };

    let eq_live = if opt_bool(args, "include_eq", false) && want_reload {
        let res = crate::tools::eq_sync::sync_eq_to_desktop(state, args, false)?;
        if res.as_ref().is_some_and(|v| v["live_reloaded"].as_bool() == Some(true)) {
            pushed.push("eq");
        }
        res
    } else {
        None
    };

    Ok(json!({
        "action": "push",
        "data_dir": dir,
        "pushed": pushed,
        "app_running": app_running,
        "live_reloaded": live_reloaded,
        "in_progress": in_progress,
        "timed_out": timed_out,
        "ack": ack,
        "eq_live_reload": eq_live,
        "hint": hint,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ServerConfig;

    #[test]
    fn mcp03_repull_settings_overwrites_stale_routing_fields() {
        let dir = std::env::temp_dir().join(format!("sweepspot-desktop-sync-mcp03-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings_path = dir.join("settings.json");

        std::fs::write(
            &settings_path,
            serde_json::to_string(&json!({
                "input_id": "mic-v1",
                "output_id": "dac-v1",
                "crossover_hz": 80.0,
                "enabled_channels": { "dac-v1": [0, 1] },
                "roles": { "dac-v1": { "0": "left", "1": "right" } }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut state = ServerState::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        pull_from_desktop(
            &mut state,
            &json!({ "include_planner": false, "include_session": false }),
            Some(dir.to_str().unwrap()),
        )
        .unwrap();
        let hw = state.hardware.as_ref().unwrap();
        assert_eq!(hw.routing.input_id.as_deref(), Some("mic-v1"));
        assert_eq!(hw.routing.output_id.as_deref(), Some("dac-v1"));
        assert_eq!(hw.routing.channels.as_deref(), Some(&[0, 1][..]));
        assert_eq!(hw.default_crossover_hz, Some(80.0));

        // Second pull updates output_id, channels, roles, and crossover while omitting input_id.
        std::fs::write(
            &settings_path,
            serde_json::to_string(&json!({
                "output_id": "dac-v2",
                "crossover_hz": 95.0,
                "enabled_channels": { "dac-v2": [0, 1, 2] },
                "roles": { "dac-v2": { "0": "left", "1": "right", "2": "sub" } }
            }))
            .unwrap(),
        )
        .unwrap();

        pull_from_desktop(
            &mut state,
            &json!({ "include_planner": false, "include_session": false }),
            Some(dir.to_str().unwrap()),
        )
        .unwrap();
        let hw2 = state.hardware.as_ref().unwrap();
        assert_eq!(hw2.routing.input_id.as_deref(), Some("mic-v1"));
        assert_eq!(hw2.routing.output_id.as_deref(), Some("dac-v2"));
        assert_eq!(hw2.routing.channels.as_deref(), Some(&[0, 1, 2][..]));
        assert_eq!(hw2.routing.roles.as_ref().unwrap().get("2").map(String::as_str), Some("sub"));
        assert_eq!(hw2.default_crossover_hz, Some(95.0));

        // Pushing a layout into a fresh folder clears `show_intro` so the first-run modal stays dismissed.
        let fresh_dir = dir.join("fresh");
        let planner_path = write_planner_json(&fresh_dir, &state.layout).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(planner_path).unwrap()).unwrap();
        assert_eq!(saved["show_intro"], json!(false));

        let _ = std::fs::remove_dir_all(dir);
    }
}
