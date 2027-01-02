//! Helper for locating and launching the SweepSpot desktop GUI detached from the MCP server.

use crate::state::ServerState;
use crate::tools::desktop_sync::write_planner_json;
use serde_json::{json, Value};
use sph_core::live_reload::{self, AppPresence, MAX_WAIT_MS};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) enum LaunchResult {
    Ready(AppPresence, &'static str),
    EarlyReturn(Value),
}

pub(super) fn maybe_launch_gui(
    state: &mut ServerState,
    args: &Value,
    desktop_dir: Option<&Path>,
    explicit_dir: Option<&str>,
    launch_if_closed: bool,
    sync_layout: bool,
) -> Result<LaunchResult, String> {
    let launch_blocked = std::env::var_os("SWEEPSPOT_NO_GUI_LAUNCH").is_some_and(|v| v == "1");
    if !launch_if_closed || launch_blocked {
        return Ok(LaunchResult::EarlyReturn(json!({
            "action": "show_app",
            "app_running": false,
            "launched": false,
            "navigated": false,
            "data_dir": desktop_dir,
            "hint": "SweepSpot desktop app is not currently running (launch_if_closed=false)."
        })));
    }
    let exe = find_desktop_gui_executable()
        .ok_or("could not locate the 'sweepspot' GUI executable to launch automatically")?;
    let mut layout_sync = "none";
    if let Some(d) = desktop_dir {
        let push_layout = args.get("push_layout").and_then(Value::as_bool) == Some(true);
        if sync_layout && (state.layout_modified_since_desktop_sync || push_layout) {
            let written = write_planner_json(d, &state.layout)?;
            state.layout_path = Some(written);
            state.layout_modified_since_desktop_sync = false;
            layout_sync = "pushed_before_launch";
        }
    }
    let mut cmd = Command::new(&exe);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = desktop_dir {
        if explicit_dir.is_some() || std::env::var_os("SWEEPSPOT_DATA_DIR").is_some() {
            cmd.env("SWEEPSPOT_DATA_DIR", d);
        }
    }
    if let Some(runs) = args.get("demo_runs").and_then(Value::as_u64) {
        cmd.arg(format!("--demo={}", runs.min(10)));
    } else if args.get("demo").and_then(Value::as_bool).unwrap_or(false) {
        cmd.arg("--demo=0");
    }
    cmd.spawn().map_err(|e| format!("failed to launch SweepSpot GUI '{}': {e}", exe.display()))?;

    let launch_wait_ms = args.get("wait_ms").and_then(Value::as_u64).unwrap_or(6_000).min(MAX_WAIT_MS);
    let deadline = Instant::now() + Duration::from_millis(launch_wait_ms);
    while Instant::now() < deadline {
        if let Some(p) = desktop_dir.and_then(live_reload::read_live_app) {
            return Ok(LaunchResult::Ready(p, layout_sync));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(LaunchResult::EarlyReturn(json!({
        "action": "show_app",
        "launched": true,
        "app_running": false,
        "navigated": false,
        "executable": exe,
        "data_dir": desktop_dir,
        "layout_sync": layout_sync,
        "hint": "Launched SweepSpot GUI; the window is still starting up. Call show_app again once it finishes opening."
    })))
}

fn find_desktop_gui_executable() -> Option<PathBuf> {
    let gui_name = if cfg!(windows) { "sweepspot.exe" } else { "sweepspot" };
    if let Ok(cur) = std::env::current_exe() {
        let stem = cur.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        if stem == "sweepspot" {
            return Some(cur);
        }
        if let Some(parent) = cur.parent() {
            let sibling = parent.join(gui_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(gui_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}
