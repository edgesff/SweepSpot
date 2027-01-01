//! Synchronous, panic-safe JSON-RPC 2.0 MCP stdio protocol engine.
//!
//! Zero async runtime required: `sph-core` and `sph-audio` are synchronous / thread-based,
//! so a blocking line-delimited JSON-RPC loop keeps compile times fast and deterministic.

use crate::prompts;
use crate::resources;
use crate::safety::sanitize_value;
use crate::state::{ProgressSink, ServerConfig, ServerState};
use crate::tools;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc};

pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
pub const LATEST_PROTOCOL_VERSION: &str = "2025-03-26";

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_INTERNAL: i64 = -32603;

/// Complete MCP server instance owning [`ServerState`].
pub struct Server {
    pub state: ServerState,
    initialized: bool,
}

impl Server {
    pub fn new(config: ServerConfig) -> Result<Self, String> {
        Ok(Self { state: ServerState::new(config)?, initialized: false })
    }

    /// Run the blocking line-delimited JSON-RPC stdio loop until EOF.
    pub fn run_stdio<R: BufRead, W: Write>(&mut self, reader: R, mut writer: W) -> std::io::Result<()> {
        for line_res in reader.lines() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line_with_writer(trimmed, &mut writer) {
                writer.write_all(reply.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        self.state.stop_audition();
        Ok(())
    }

    /// Process one raw JSON-RPC message string. Returns `None` for notifications.
    pub fn handle_line(&mut self, raw: &str) -> Option<String> {
        self.handle_line_inner::<std::io::Sink>(raw, None)
    }

    /// Process one raw JSON-RPC message string, emitting real-time notifications to `writer`.
    pub fn handle_line_with_writer<W: Write>(&mut self, raw: &str, writer: &mut W) -> Option<String> {
        self.handle_line_inner(raw, Some(writer))
    }

    fn handle_line_inner<W: Write>(&mut self, raw: &str, writer: Option<&mut W>) -> Option<String> {
        let msg: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_json(Value::Null, ERR_PARSE, &format!("JSON parse error: {e}")));
            }
        };
        self.handle_value_inner(msg, writer).map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "{}".into()))
    }

    /// Process one parsed JSON-RPC object (or batch). Returns `None` for notifications.
    pub fn handle_value(&mut self, msg: Value) -> Option<Value> {
        self.handle_value_inner::<std::io::Sink>(msg, None)
    }

    /// Process one parsed JSON-RPC object (or batch), emitting real-time notifications to `writer`.
    pub fn handle_value_with_writer<W: Write>(&mut self, msg: Value, writer: &mut W) -> Option<Value> {
        self.handle_value_inner(msg, Some(writer))
    }

    fn handle_value_inner<W: Write>(&mut self, msg: Value, mut writer: Option<&mut W>) -> Option<Value> {
        if let Value::Array(batch) = msg {
            if batch.is_empty() {
                return Some(error_value(Value::Null, ERR_INVALID_REQUEST, "empty JSON-RPC batch"));
            }
            let replies: Vec<Value> =
                batch.into_iter().filter_map(|item| self.handle_single(item, writer.as_deref_mut())).collect();
            return (!replies.is_empty()).then_some(Value::Array(replies));
        }
        self.handle_single(msg, writer)
    }

    fn handle_single<W: Write>(&mut self, msg: Value, writer: Option<&mut W>) -> Option<Value> {
        let obj = match msg.as_object() {
            Some(o) => o,
            None => return Some(error_value(Value::Null, ERR_INVALID_REQUEST, "request must be a JSON object")),
        };
        let id = obj.get("id").cloned();
        let req_id = id.clone().unwrap_or(Value::Null);

        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_value(req_id, ERR_INVALID_REQUEST, "jsonrpc field must be \"2.0\""));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Some(error_value(req_id, ERR_INVALID_REQUEST, "missing method"));
        };
        let is_notification = id.is_none();
        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications never receive JSON-RPC responses.
        if is_notification {
            match method {
                "notifications/initialized" | "initialized" => {
                    self.initialized = true;
                }
                "notifications/cancelled" => {
                    self.state.request_cancel();
                }
                _ => {}
            }
            return None;
        }

        let result = self.dispatch_request(method, params, writer);
        Some(match result {
            Ok(val) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": sanitize_value(val),
            }),
            Err((code, message)) => error_value(req_id, code, &message),
        })
    }

    fn dispatch_request<W: Write>(
        &mut self,
        method: &str,
        params: Value,
        writer: Option<&mut W>,
    ) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => {
                let requested =
                    params.get("protocolVersion").and_then(Value::as_str).unwrap_or(LATEST_PROTOCOL_VERSION);
                let version = if PROTOCOL_VERSIONS.contains(&requested) { requested } else { LATEST_PROTOCOL_VERSION };
                self.initialized = true;
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false },
                        "prompts": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "sweepspot-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "SweepSpot headless, hardware-agnostic acoustic measurement, 3D room planner, crossover/subwoofer alignment, Room EQ / MSO / Mixed-Phase FIR / MIMO ART, and live DSP deployment server. Natural-language workflow rules: (1) To show/launch the SweepSpot desktop app and navigate to the Room Planner (or Measure/Bass/EQ/SoundLab/MCP, 2D/3D/Side view, or heatmap overlay), call sync_desktop_app_state(action='show_app', tab='planner'). (2) Room layout handover is seamless: room_layout_manage automatically pulls the live room from a running SweepSpot window on first use and live-reloads edits straight back to the GUI; pass natural units directly (e.g. action='update_room', height='236cm' or '2.3 meters'; action='move_speaker', role='left', away_from_front_wall='20cm' or toward_room_center='20cm'). Read sweepspot://schemas/room for exact complex Footprint/Ceiling/PanelType/RoomObject JSON, use room_layout_manage action='undo'/'redo' to step through edits, room_panel_types for custom absorption curves, diffuser scattering and legacy panels, room_group_edit for multi-object edits (including action='arrange_grid' for ceiling panels), room_snapshots to save/compare/load room variants, render_room_plan (or sweepspot://room/preview.svg) to inspect the SVG floor plan or pass format='png'/'both' (and include_png=true on compute_room_heatmap, get_position_report, and solve_eq) for inline PNG image blocks, room_layout_manage action='edit_polygon'/'switch_speaker_preset' for polygon wall shaping and speaker preset switching preserving furniture, compute_room_heatmap(view='side') for vertical cross-sections, generate_setup_sheet for printable metric/imperial room sheets, export_session_csv to export planner or measured curves, export_session_wav for 32-bit float impulse WAVs, and session_manage action='batch_set_hidden'/'batch_delete_positions' for bulk session cleanup. (3) Whenever the user says they configured the Room Planner or Measure Setup in SweepSpot, call sync_desktop_app_state(action='pull') to import planner.json, settings.json (mic/output/calibration/roles), and autosave.sphs. To push or live-reload Measure settings (input_id, output_id, enabled_channels, roles, stereo_sub, crossover_hz, crossover_mode, bass_shelf_db), pass settings={...} or include_settings=true to sync_desktop_app_state(action='push'). To live-reload any file (.sphroom, planner.json, .sphs, mic calibration, hardware-profile.json) into the running app without restarting, call sync_desktop_app_state(action='load_file', path='...'). (4) run_measurement supports preflight_check=true (300 ms passive dead-mic/clipping check), emits per-channel failure diagnostics on deconvolution errors, streams MCP notifications/progress when _meta.progressToken is supplied, honors notifications/cancelled cooperatively across measurements/sim/heatmaps, and automatically sends a lightweight incremental take delta (and optional mirrored settings) to a running SweepSpot desktop app, switches it to Measure, and selects & scrolls straight to the newly captured position without needing a second sync_desktop_app_state call (pass switch_tab=false to stay on the current tab, or live_reload=false to opt out). You can also jump to any position via sync_desktop_app_state(action='show_app', tab='measure', position='latest'|'best'|<index or name>). fit_room_from_measurement includes sim_vs_measured comparison metrics and config mismatch diagnostics by default (include_sim_vs_measured=true). (5) When the user asks 'how should I configure my subwoofer?', call recommend_crossover and align_subwoofers (source='auto' works on both real measurements and the 3D Room Planner) to return exact AVR/DSP crossover, distance/delay, gain trim, and subwoofer plate-amp LPF/phase knob settings. (6) When the user says they physically moved a speaker (e.g. 'I moved my left speaker 20cm farther from the wall / towards the middle of the room'), call room_layout_manage(action='move_speaker', ...) to record the geometric expectation & update the planner live, then run run_measurement(mode='single_anchored', moved_channel=..., anchor_channel=...) (or a full sweep) — move_verification automatically confirms the physical move via measured radial distance to mic and arrival delay relative to the unmoved anchor speaker. Keep sweep levels safe (default -18 dBFS)."
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(tools::list_tools()),
            "tools/call" => self.handle_tool_call(params, writer),
            "resources/list" => Ok(resources::list_resources()),
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .ok_or_else(|| (ERR_INVALID_PARAMS, "missing required parameter: uri".to_string()))?;
                resources::read_resource(&self.state, uri).map_err(|e| (ERR_INVALID_PARAMS, e))
            }
            "prompts/list" => Ok(prompts::list_prompts()),
            "prompts/get" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| (ERR_INVALID_PARAMS, "missing required parameter: name".to_string()))?;
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                prompts::get_prompt(name, &args).map_err(|e| (ERR_INVALID_PARAMS, e))
            }
            "logging/setLevel" => Ok(json!({})),
            _ => Err((ERR_METHOD_NOT_FOUND, format!("method not found: {method}"))),
        }
    }

    fn handle_tool_call<W: Write>(&mut self, params: Value, writer: Option<&mut W>) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (ERR_INVALID_PARAMS, "tools/call requires 'name' string".to_string()))?;
        let args = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(v) => v.clone(),
        };
        if !args.is_object() {
            return Err((ERR_INVALID_PARAMS, "tools/call 'arguments' must be a JSON object".to_string()));
        }

        let progress_token = extract_progress_token(&params);
        self.state.reset_cancel();

        let outcome = run_with_progress(&mut self.state, writer, progress_token, |state| {
            tools::call_tool_classified(state, name, &args)
        });
        match outcome {
            Ok(Ok(val)) => format_tool_ok(val),
            Ok(Err(tools::ToolCallError::UnknownTool(err_msg))) => Err((ERR_INVALID_PARAMS, err_msg)),
            Ok(Err(tools::ToolCallError::Execution(err_msg))) => Ok(json!({
                "content": [{ "type": "text", "text": json!({ "error": err_msg }).to_string() }],
                "isError": true
            })),
            Err(panic_payload) => {
                let msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "internal panic during tool execution".to_string()
                };
                Ok(json!({
                    "content": [{ "type": "text", "text": json!({ "error": format!("tool '{name}' panicked: {msg}") }).to_string() }],
                    "isError": true
                }))
            }
        }
    }
}

enum ProgressEvent {
    Line(String),
    Done,
}

struct SinkGuard<'a> {
    state: &'a mut ServerState,
    tx: mpsc::Sender<ProgressEvent>,
}

impl Drop for SinkGuard<'_> {
    fn drop(&mut self) {
        self.state.set_progress_sink(None);
        let _ = self.tx.send(ProgressEvent::Done);
    }
}

fn extract_progress_token(params: &Value) -> Option<Value> {
    match params.get("_meta").and_then(|m| m.get("progressToken")) {
        Some(Value::String(s)) if !s.is_empty() => Some(Value::String(s.clone())),
        Some(Value::Number(n)) => Some(Value::Number(n.clone())),
        _ => None,
    }
}

fn format_progress_notification(token: &Value, progress: f64, total: Option<f64>, message: &str) -> String {
    let mut params = serde_json::Map::new();
    params.insert("progressToken".into(), token.clone());
    params.insert("progress".into(), json!(progress));
    if let Some(t) = total {
        params.insert("total".into(), json!(t));
    }
    if !message.is_empty() {
        params.insert("message".into(), Value::String(message.to_string()));
    }
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": Value::Object(params),
    }))
    .unwrap_or_else(|_| "{}".into())
}

fn run_with_progress<W, F, R>(
    state: &mut ServerState,
    writer: Option<&mut W>,
    progress_token: Option<Value>,
    f: F,
) -> std::thread::Result<R>
where
    W: Write,
    F: FnOnce(&mut ServerState) -> R + Send,
    R: Send,
{
    match (progress_token, writer) {
        (Some(token), Some(out)) => {
            let (tx, rx) = mpsc::channel::<ProgressEvent>();
            let sink_tx = tx.clone();
            let sink: ProgressSink = Arc::new(move |progress, total, message| {
                if !progress.is_finite() {
                    return;
                }
                let clean_total = total.filter(|t| t.is_finite() && *t > 0.0);
                let line = format_progress_notification(&token, progress, clean_total, message);
                let _ = sink_tx.send(ProgressEvent::Line(line));
            });
            let guard = SinkGuard { state, tx };
            guard.state.set_progress_sink(Some(sink));
            std::thread::scope(|scope| {
                let handle = scope.spawn(move || {
                    let guard = guard;
                    let res = catch_unwind(AssertUnwindSafe(|| f(guard.state)));
                    drop(guard);
                    res
                });
                for evt in rx {
                    match evt {
                        ProgressEvent::Line(line) => {
                            let _ = out.write_all(line.as_bytes());
                            let _ = out.write_all(b"\n");
                            let _ = out.flush();
                        }
                        ProgressEvent::Done => break,
                    }
                }
                handle.join().unwrap_or_else(Err)
            })
        }
        _ => {
            state.set_progress_sink(None);
            catch_unwind(AssertUnwindSafe(|| f(state)))
        }
    }
}

fn format_tool_ok(mut val: Value) -> Result<Value, (i64, String)> {
    let images = crate::image_blocks::extract_image_blocks(&mut val);
    let text = serde_json::to_string_pretty(&sanitize_value(val))
        .map_err(|e| (ERR_INTERNAL, format!("failed to serialize tool response: {e}")))?;
    let mut content = Vec::with_capacity(1 + images.len());
    content.push(json!({ "type": "text", "text": text }));
    content.extend(images);
    Ok(json!({
        "content": content,
        "isError": false
    }))
}

fn error_value(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn error_json(id: Value, code: i64, message: &str) -> String {
    serde_json::to_string(&error_value(id, code, message)).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp12_jsonrpc_compliance_invalid_req_null_args_and_unknown_tool() {
        let mut srv = Server::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();

        let empty_reply = srv.handle_value(json!({})).expect("invalid object must reply");
        assert_eq!(empty_reply["error"]["code"], ERR_INVALID_REQUEST);
        assert!(empty_reply["id"].is_null());

        let bad_reply = srv.handle_value(json!({ "foo": 1 })).expect("missing jsonrpc/method must reply");
        assert_eq!(bad_reply["error"]["code"], ERR_INVALID_REQUEST);
        assert!(bad_reply["id"].is_null());

        assert!(srv.handle_value(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());

        let null_args = srv
            .handle_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "list_audio_devices", "arguments": null }
            }))
            .unwrap();
        assert_eq!(null_args["result"]["isError"], false);

        let unknown = srv
            .handle_value(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "no_such_tool", "arguments": {} }
            }))
            .unwrap();
        assert_eq!(unknown["error"]["code"], ERR_INVALID_PARAMS);
        assert_eq!(unknown["id"], 2);
    }

    #[test]
    fn notifications_cancelled_sets_cancel_flag() {
        let mut srv = Server::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        assert!(!srv.state.is_cancelled());

        let reply = srv.handle_value(json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 7 }
        }));
        assert!(reply.is_none());
        assert!(srv.state.is_cancelled());

        let res = srv
            .handle_value(json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "list_audio_devices", "arguments": {} }
            }))
            .unwrap();
        assert_eq!(res["result"]["isError"], false);
        assert!(!srv.state.is_cancelled());
    }

    #[test]
    fn progress_notifications_emitted_with_token_and_suppressed_without() {
        let mut srv = Server::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();

        let mut buf = Vec::new();
        let res = run_with_progress(&mut srv.state, Some(&mut buf), Some(json!("tok-1")), |state| {
            state.report_progress(f64::NAN, Some(2.0), "ignored");
            state.report_progress(0.5, Some(2.0), "sweeping");
            state.report_progress(1.0, Some(0.0), "");
            42
        })
        .unwrap();
        assert_eq!(res, 42);
        assert!(srv.state.progress_sink.is_none());

        let text = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(
            first,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {
                    "progressToken": "tok-1",
                    "progress": 0.5,
                    "total": 2.0,
                    "message": "sweeping"
                }
            })
        );

        let second: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(
            second,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {
                    "progressToken": "tok-1",
                    "progress": 1.0
                }
            })
        );

        let mut suppressed = Vec::new();
        run_with_progress(&mut srv.state, Some(&mut suppressed), None, |state| {
            state.report_progress(0.5, Some(1.0), "should not emit");
        })
        .unwrap();
        assert!(suppressed.is_empty());

        let mut via_rpc = Vec::new();
        let rpc_reply = srv
            .handle_value_with_writer(
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "list_audio_devices",
                        "arguments": {},
                        "_meta": { "progressToken": "tok-2" }
                    }
                }),
                &mut via_rpc,
            )
            .unwrap();
        assert_eq!(rpc_reply["result"]["isError"], false);
        assert!(srv.state.progress_sink.is_none());
    }

    #[test]
    fn progress_sink_cleared_on_panic() {
        let mut srv = Server::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        let mut buf = Vec::new();

        let outcome = run_with_progress(&mut srv.state, Some(&mut buf), Some(json!("panic-tok")), |state| {
            assert!(state.progress_sink.is_some());
            state.report_progress(0.25, Some(1.0), "before panic");
            panic!("boom");
        });
        assert!(outcome.is_err());
        assert!(srv.state.progress_sink.is_none());

        let text = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let note: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(note["method"], "notifications/progress");
        assert_eq!(note["params"]["progressToken"], "panic-tok");
        assert_eq!(note["params"]["progress"], 0.25);
        assert_eq!(note["params"]["message"], "before panic");
    }

    #[test]
    fn extract_image_blocks_splits_mcp_content_without_leaking_key() {
        let mut with_image = json!({ "ok": true });
        with_image.as_object_mut().unwrap().insert(
            crate::image_blocks::MCP_IMAGES_KEY.into(),
            json!([{ "data": "iVBORw0KGgo=", "mimeType": "image/png" }]),
        );
        let res = format_tool_ok(with_image).unwrap();
        assert_eq!(res["isError"], false);
        let content = res["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        let parsed: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["ok"], true);
        assert!(parsed.get(crate::image_blocks::MCP_IMAGES_KEY).is_none());
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "iVBORw0KGgo=");

        let plain = format_tool_ok(json!({ "ok": true })).unwrap();
        assert_eq!(plain["content"].as_array().unwrap().len(), 1);
    }
}
