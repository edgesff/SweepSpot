//! MCP tool registry and dispatcher across all SweepSpot capabilities.

pub mod analyze;
pub mod analyze_extra;
pub mod chart_helpers;
pub mod demo_control;
pub mod desktop_settings;
pub mod desktop_sync;
pub mod desktop_sync_schema;
pub mod devices;
pub mod dsp_deploy;
pub mod eq;
pub mod eq_export;
pub mod eq_sync;
pub mod export_csv;
pub mod export_wav;
pub mod gui_launch;
pub mod helpers;
pub mod live_reload;
pub mod measure;
pub mod measure_diag;
pub mod move_verify;
pub mod pipewire;
pub mod planner;
pub mod planner_geometry;
pub mod planner_items;
pub mod planner_moves;
pub mod planner_panel_types;
pub mod planner_polygon;
pub mod planner_preview;
pub mod planner_preview_shapes;
pub mod planner_schemas_doc;
pub mod planner_sim;
pub mod schemas;
pub mod schemas_extra;
pub mod schemas_planner;
pub mod session;
pub mod session_sync;
pub mod setup_sheet;
pub mod sim_compare;
pub mod snapshots;
pub mod sub_guide;

use crate::state::ServerState;
use serde_json::{json, Value};

pub fn list_tools() -> Value {
    let mut tools = vec![crate::hardware::tool_schema(), desktop_sync::tool_schema(), dsp_deploy::tool_schema()];
    tools.extend(schemas::core_tool_schemas());
    tools.extend(schemas_planner::planner_and_pipewire_schemas());
    json!({ "tools": tools })
}

pub enum ToolCallError {
    UnknownTool(String),
    Execution(String),
}

pub fn call_tool(state: &mut ServerState, name: &str, args: &Value) -> Result<Value, String> {
    call_tool_classified(state, name, args).map_err(|e| match e {
        ToolCallError::UnknownTool(m) | ToolCallError::Execution(m) => m,
    })
}

pub fn call_tool_classified(state: &mut ServerState, name: &str, args: &Value) -> Result<Value, ToolCallError> {
    let res = match name {
        "hardware_profile_manage" => crate::hardware::hardware_profile_manage(state, args),
        "sync_desktop_app_state" => desktop_sync::sync_desktop_app_state(state, args),
        "dsp_deploy" => dsp_deploy::dsp_deploy(state, args),
        "list_audio_devices" => devices::list_audio_devices(state, args),
        "check_mic_level" => devices::check_mic_level(state, args),
        "load_calibration" => devices::load_calibration(state, args),
        "run_signal_chain_check" => devices::run_signal_chain_check(state, args),
        "audition_eq" => devices::audition_eq(state, args),
        "session_manage" => session::session_manage(state, args),
        "demo_room_control" => demo_control::demo_room_control(state, args),
        "run_measurement" => measure::run_measurement(state, args),
        "extract_shared_sub" => measure::extract_shared_sub(state, args),
        "get_position_report" => analyze::get_position_report(state, args),
        "compare_positions" => analyze::compare_positions(state, args),
        "recommend_crossover" => analyze::recommend_crossover(state, args),
        "align_subwoofers" => analyze::align_subwoofers(state, args),
        "analyze_bass_breakdown" => analyze_extra::analyze_bass_breakdown(state, args),
        "fit_room_from_measurement" => analyze_extra::fit_room_from_measurement(state, args),
        "solve_eq" => eq::solve_eq(state, args),
        "modify_and_evaluate_eq" => eq::modify_and_evaluate_eq(state, args),
        "export_eq" => eq_export::export_eq(state, args),
        "room_layout_manage" => planner::room_layout_manage(state, args),
        "room_panel_types" => {
            let action = helpers::opt_str(args, "action").unwrap_or("list").to_ascii_lowercase();
            let mutating = matches!(
                action.as_str(),
                "add"
                    | "add_basic_diffuser"
                    | "update"
                    | "duplicate"
                    | "delete"
                    | "assign"
                    | "upsert_legacy_panel"
                    | "remove_legacy_panel"
            );
            run_with_layout_undo_and_sync(state, args, mutating, planner_items::room_panel_types)
        }
        "room_group_edit" => {
            let action = helpers::opt_str(args, "action").unwrap_or("").to_ascii_lowercase();
            let mutating = matches!(action.as_str(), "move" | "set_properties" | "delete" | "arrange_grid");
            run_with_layout_undo_and_sync(state, args, mutating, planner_items::room_group_edit)
        }
        "room_snapshots" => snapshots::room_snapshots(state, args),
        "render_room_plan" => planner_preview::render_room_plan(state, args),
        "export_session_csv" => export_csv::export_session_csv(state, args),
        "generate_setup_sheet" => setup_sheet::generate_setup_sheet(state, args),
        "export_session_wav" => export_wav::export_session_wav(state, args),
        "analyze_room_layout" => planner_sim::analyze_room_layout(state, args),
        "auto_place_layout" => planner_sim::auto_place_layout(state, args),
        "evaluate_candidate_positions" => planner_sim::evaluate_candidate_positions(state, args),
        "compute_room_heatmap" => planner_sim::compute_room_heatmap(state, args),
        "apply_planner_tip" => planner_sim::apply_planner_tip(state, args),
        "pipewire_control" => pipewire::pipewire_control(state, args),
        other => {
            return Err(ToolCallError::UnknownTool(format!(
                "unknown tool '{other}'; call tools/list to inspect available SweepSpot tools"
            )));
        }
    };
    res.map_err(ToolCallError::Execution)
}

fn run_with_layout_undo_and_sync(
    state: &mut ServerState,
    args: &Value,
    mutating: bool,
    f: fn(&mut ServerState, &Value) -> Result<Value, String>,
) -> Result<Value, String> {
    live_reload::ensure_desktop_layout_handover(state, args);
    let prev = mutating.then(|| state.layout.clone());
    let mut val = match f(state, args) {
        Ok(v) => v,
        Err(e) => {
            if let Some(prev_layout) = prev {
                state.layout = prev_layout;
            }
            return Err(e);
        }
    };
    if let Some(prev_layout) = prev {
        if state.layout != prev_layout {
            let after = std::mem::replace(&mut state.layout, prev_layout);
            state.push_layout_undo();
            state.layout = after;
            if let Some(obj) = val.as_object_mut() {
                if obj.contains_key("undo_depth") {
                    obj.insert("undo_depth".into(), json!(state.layout_undo.len()));
                }
                if obj.contains_key("redo_depth") {
                    obj.insert("redo_depth".into(), json!(state.layout_redo.len()));
                }
            }
        }
        let live = live_reload::sync_modified_layout_to_desktop(state, args)?;
        Ok(live_reload::attach_live_reload(val, live))
    } else {
        Ok(val)
    }
}
