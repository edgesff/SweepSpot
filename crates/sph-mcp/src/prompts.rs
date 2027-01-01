//! MCP workflow prompts guiding agents through complete acoustic calibration workflows.

use serde_json::{json, Value};

pub fn list_prompts() -> Value {
    json!({
        "prompts": [
            {
                "name": "calibrate-stereo-sub",
                "description": "End-to-end speaker + subwoofer measurement, crossover recommendation, sub alignment, Room EQ / FIR synthesis, DSP export, and verification sweep (adapts to any user hardware profile).",
                "arguments": [
                    { "name": "calibration_path", "description": "Path to microphone calibration .txt file", "required": false },
                    { "name": "export_format", "description": "Target DSP format: pipewire, camilladsp, equalizer_apo, minidsp, rew, fir_wav, or peq_summary", "required": false }
                ]
            },
            {
                "name": "configure-subwoofer",
                "description": "Actionable subwoofer setup checklist (crossover Hz, AVR speaker size/distance/delay, subwoofer plate-amp LPF/phase/gain knobs, and placement check) using measurements if available or the 3D Room Planner.",
                "arguments": [
                    { "name": "source", "description": "auto, measured, or planner", "required": false }
                ]
            },
            {
                "name": "optimize-room-placement",
                "description": "Load a .sphroom layout, analyze modal bass & 3D reflections, optimize speaker/sub/panel placement, evaluate practical candidate spots, and compare with real measurements.",
                "arguments": [
                    { "name": "room_path", "description": "Path to .sphroom or planner.json file", "required": false }
                ]
            },
            {
                "name": "design-mimo-art",
                "description": "Design and compare Auto PEQ, Mixed-Phase FIR, and MIMO Active Room Treatment (ART / CABS) filters for multi-speaker bass arrays and export to PipeWire convolver or CamillaDSP.",
                "arguments": [
                    { "name": "source", "description": "Source: measured or planner", "required": false }
                ]
            },
            {
                "name": "verify-pipewire-rig",
                "description": "Audit a Linux PipeWire crossover/filter-chain setup for gain staging, WirePlumber safety, live parameters, and closed-loop microphone verification.",
                "arguments": [
                    { "name": "node_name", "description": "PipeWire filter-chain sink node.name", "required": false }
                ]
            },
            {
                "name": "guided-speaker-walk",
                "description": "Interactive incremental single-speaker or subwoofer placement sweep series (e.g. moving left speaker step-by-step from front and side walls) with live SBIR/bass comparison after every move.",
                "arguments": [
                    { "name": "speaker", "description": "Which speaker/sub is being moved (e.g. left, right, sub)", "required": false },
                    { "name": "step_cm", "description": "Increment size in cm (e.g. 10 or 15)", "required": false }
                ]
            },
            {
                "name": "apply-eq-and-verify",
                "description": "Deploy solved SweepSpot EQ live into EqualizerAPO, PipeWire, or CamillaDSP via dsp_deploy, run a confirmation verification sweep, and compare Before vs After EQ.",
                "arguments": [
                    { "name": "target", "description": "DSP target: auto, equalizer_apo, pipewire, or camilladsp", "required": false }
                ]
            },
            {
                "name": "build-room-from-scratch",
                "description": "Build a complete 3D Room Planner layout from a plain-language description, including polygon wall shaping, speaker presets, furniture, floor-plan rendering, snapshots, and a setup sheet.",
                "arguments": [
                    { "name": "room_description", "description": "Plain-language room shape, dimensions, speakers, and furniture description", "required": false }
                ]
            },
            {
                "name": "treat-room-acoustics",
                "description": "Diagnose room decay and reflections, select or define custom acoustic panel types, arrange ceiling/wall absorber grids, apply top planner tips, and generate a treatment shopping list.",
                "arguments": [
                    { "name": "target_rt60_s", "description": "Target RT60 reverberation time in seconds (e.g. 0.30)", "required": false }
                ]
            },
            {
                "name": "multi-point-listening-area",
                "description": "Run a guided 3- or 5-point listening-area measurement walk, verify seat-to-seat consistency, solve spatially guarded multi-seat EQ, and export CSV and WAV data.",
                "arguments": [
                    { "name": "points", "description": "Number of listening-area measurement points (default: 3; typically 3 or 5)", "required": false }
                ]
            }
        ]
    })
}

pub fn get_prompt(name: &str, args: &Value) -> Result<Value, String> {
    let arg_str = |k: &str, def: &str| -> String {
        args.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(def).to_string()
    };

    let (desc, text) = match name {
        "calibrate-stereo-sub" => {
            let cal = arg_str("calibration_path", "<ask user or auto-detect>");
            let fmt = arg_str("export_format", "pipewire");
            (
                "Guided end-to-end 2.1 speaker + subwoofer room calibration",
                format!(
                    "Execute a thorough, hardware-agnostic room calibration using SweepSpot MCP tools:\n\
                     1. Call `hardware_profile_manage` (action='get') to inspect the user's speakers, subwoofers, DSP capabilities, and PEQ/FIR limits (or ask the user to describe their rig and store it with action='set').\n\
                     2. Call `list_audio_devices` and `load_calibration` (calibration: {cal}).\n\
                     3. Call `check_mic_level` to confirm the mic is live, unclipped, and not silent.\n\
                     4. Optional preflight: run `run_signal_chain_check` on the reference main speaker to rule out hidden AGC/Dynamic EQ.\n\
                     5. Call `run_measurement` at safe level (-18 dBFS) across all active channels. Save the session via `session_manage`.\n\
                     6. Call `get_position_report`, `recommend_crossover`, `align_subwoofers`, and `analyze_bass_breakdown`.\n\
                     7. Compare `solve_eq` across modes supported by the hardware profile (`auto_peq`, `mso`, `mixed_phase`, `mimo_art`), respecting Toole-safe Schroeder ceiling and PEQ/FIR limits.\n\
                     8. Export the winning DSP chain with `export_eq` (format: {fmt}) and present clear before/after roughness, ringing decay, headroom, and hardware setup instructions."
                ),
            )
        }
        "configure-subwoofer" => {
            let src = arg_str("source", "auto");
            (
                "Actionable subwoofer crossover, delay/phase, plate-amp, and placement setup",
                format!(
                    "Answer 'how should I configure my subwoofer?' with concrete, hardware-ready settings (source: `{src}`):\n\
                     1. Check the user's hardware profile (`hardware_profile_manage` action='get') and live desktop room/session (`sync_desktop_app_state` action='inspect' / 'pull' if needed).\n\
                     2. Call `recommend_crossover(source='{src}')` and `align_subwoofers(source='{src}')` — both automatically use real measurements if a subwoofer was measured, or fall back seamlessly to the 3D Room Planner.\n\
                     3. Present the exact `hardware_setup_guide`: AVR/DSP speaker size & crossover Hz, AVR subwoofer distance (m & ft) / DSP delay (ms), subwoofer plate-amp LPF knob setting (Bypass/LFE vs Hz), 0°/180°/continuous phase setting, and volume trim (dB).\n\
                     4. If using planner predictions or if bass roughness is still high, offer to run `compute_room_heatmap(kind='speaker', speaker_index=...)` or `auto_place_layout(move_speakers=false, move_seat=false, move_subs=true)` to find an even smoother sub spot, and `sync_desktop_app_state(action='show_app', tab='planner')` to show it live."
                ),
            )
        }
        "optimize-room-placement" => {
            let room = arg_str("room_path", "<load existing .sphroom or create preset>");
            (
                "3D room placement optimization and acoustic treatment workflow",
                format!(
                    "Optimize physical speaker, subwoofer, listening seat, and panel placement:\n\
                     1. Load the room with `room_layout_manage` (action='load', path='{room}', live_reload=true) or `sync_desktop_app_state(action='load_file', path='{room}')` to also display it live in SweepSpot, or configure dimensions/furniture.\n\
                     2. Run `analyze_room_layout` with `include_3d_acoustics=true` to inspect modal bass, SBIR boundaries, early reflections, RT60, and tips.\n\
                     3. Use `compute_room_heatmap` (speaker/seat/frequency/clarity) and `evaluate_candidate_positions` to test practical spots that fit around furniture.\n\
                     4. Run `auto_place_layout` (respecting pinned items and usable-room rules) and inspect `apply_planner_tip` payoffs.\n\
                     5. If real measurements exist, run `fit_room_from_measurement` to calibrate the planner to the true room, then compare measured positions with `compare_positions`."
                ),
            )
        }
        "design-mimo-art" => {
            let source = arg_str("source", "measured");
            (
                "MIMO Active Room Treatment (ART) & Mixed-Phase FIR design comparison",
                format!(
                    "Design and benchmark multi-speaker active bass control on `{source}` data:\n\
                     1. Run `solve_eq` with mode='auto_peq' (baseline IIR).\n\
                     2. Run `solve_eq` with mode='mixed_phase' (IIR + regularized excess-phase FIR).\n\
                     3. Run `solve_eq` with mode='mimo_art' (cooperating speakers/subs active modal decay cancellation).\n\
                     4. Compare roughness_before/after, msv_before/after, fazenda_ratio_before/after, worst_ring decay ms, ISO T20/C50, preamp headroom, and per-speaker support contributions.\n\
                     5. Export the best candidate via `export_eq` (`pipewire` with `builtin:convolver` or `camilladsp`)."
                ),
            )
        }
        "verify-pipewire-rig" => {
            let node = arg_str("node_name", "sweepspot_dsp");
            (
                "Linux PipeWire filter-chain audit & live verification",
                format!(
                    "Audit and verify the live PipeWire DSP rig (node: {node}):\n\
                     1. Call `pipewire_control` with action='list_sinks_and_sources' to inspect physical DACs, combine bridges, and filter-chain sinks.\n\
                     2. Call `pipewire_control` with action='check_gain_staging' to verify physical DACs and combine bridges are at 100% (0 dB).\n\
                     3. Call `pipewire_control` with action='inspect_filter_node' for `{node}` to check live crossover, delays, gains, and PEQ bands.\n\
                     4. Run a verification `run_measurement` sweep and inspect `get_position_report` to verify measured in-room flatness."
                ),
            )
        }
        "guided-speaker-walk" => {
            let speaker = arg_str("speaker", "left");
            let step = arg_str("step_cm", "10");
            (
                "Interactive incremental single-speaker placement walk",
                format!(
                    "Guide the user through an incremental placement walk for `{speaker}` (step ~{step} cm):\n\
                     1. If the user configured their room in SweepSpot, call `sync_desktop_app_state(action='pull')` to load their exact room layout, audio devices, and calibration.\n\
                     2. Confirm the output channel for `{speaker}` and ask the user for their starting front-wall and side-wall distances.\n\
                     3. For each step, WAIT until the user says they are ready before firing a sweep. Call `run_measurement` with `channels=[ch]` (or `mode='single_anchored'` with an unmoved anchor channel for exact distance tracking), descriptive `position_name` (e.g. '{speaker}: front 40cm, side 60cm'), `note`, and `planner_move`.\n\
                     4. After each sweep, call `compare_positions` and report the per-speaker bass roughness, worst SBIR dip frequency/depth, overall score delta, and statistical significance (`verdict`/`sigma`) vs the baseline and current leader.\n\
                     5. Recommend the next move direction/increment or confirm when the user has found the sweet spot, then offer `sync_desktop_app_state(action='push')` so the winning coordinates and sweeps live-reload straight into the running SweepSpot window."
                ),
            )
        }
        "apply-eq-and-verify" => {
            let target = arg_str("target", "auto");
            (
                "Deploy solved EQ live and run closed-loop confirmation sweep",
                format!(
                    "Deploy the solved SweepSpot EQ live (target: `{target}`) and confirm the in-room improvement with a verification sweep:\n\
                     1. Confirm a solved EQ is active (`sweepspot://eq/current`) or run `solve_eq` respecting `hardware_profile_manage` limits.\n\
                     2. Call `dsp_deploy(action='apply', target='{target}')` to write the EQ atomically with backup and activate it.\n\
                     3. Wait briefly for the DSP host to reload (~400 ms for EqualizerAPO; reload PipeWire/CamillaDSP if requested).\n\
                     4. Ask the user to confirm the mic is in the same seat, then call `run_measurement(position_name='After EQ verification', note='Verified with live EQ active')`.\n\
                     5. Call `compare_positions` comparing the pre-EQ baseline vs 'After EQ verification' and report measured before/after bass roughness, dip/peak reduction, ringing, and overall score. Offer `dsp_deploy(action='bypass')` for instant A/B listening or rollback."
                ),
            )
        }
        "build-room-from-scratch" => {
            let room_desc = arg_str(
                "room_description",
                "<ask user for room shape, dimensions, speakers, seat, and major furniture>",
            );
            (
                "End-to-end 3D room construction, visual check, snapshot, and setup sheet",
                format!(
                    "Build a complete 3D Room Planner layout from this description: `{room_desc}`.\n\
                     1. Read the `sweepspot://schemas/room` resource first so every `footprint`, `ceiling`, wall, opening, speaker, and object field matches the exact schema.\n\
                     2. Configure the room shell with `room_layout_manage(action='update_room', ...)` (dimensions, `footprint`, `ceiling`, `notches`, `bays`, and live-reload flags when linked).\n\
                     3. For angled corners, chamfers, bevels, or custom walls, refine the outline with `room_layout_manage(action='edit_polygon', op=...)` (e.g. `inspect`, `cut_corner`, `move_vertex`, `move_edge`).\n\
                     4. Apply the closest speaker layout with `room_layout_manage(action='switch_speaker_preset', ...)`, then place or fine-tune each speaker/sub via `room_layout_manage(action='upsert_speaker', ...)` and furniture/doors/windows/panels via `room_layout_manage(action='upsert_object', ...)`.\n\
                     5. Call `render_room_plan` to visually verify geometry, labels, dimensions, and first-order reflections, and ask the user to confirm any guessed dimensions.\n\
                     6. Save a baseline with `room_snapshots(action='save', name='Initial room')`, then call `generate_setup_sheet` to produce the documented layout, coordinates, and setup guide."
                ),
            )
        }
        "treat-room-acoustics" => {
            let target_rt60 = arg_str("target_rt60_s", "0.30");
            (
                "Guided acoustic treatment diagnosis, panel grid layout, and shopping list",
                format!(
                    "Design a practical acoustic treatment plan targeting an RT60 around `{target_rt60} s`:\n\
                     1. Run `analyze_room_layout(include_3d_acoustics=true)` to inspect RT60, early-reflection points, modal bass decay, and prioritized planner tips.\n\
                     2. Call `room_panel_types(action='list')` to inspect existing absorption and scattering tables; add or update custom third-octave/octave materials (for a diffuser also its octave_scattering) with `room_panel_types(action='add'|'update'|'assign', ...)` as needed.\n\
                     3. Arrange ceiling cloud or wall absorber clusters cleanly using `room_group_edit(action='arrange_grid', indices=..., rows=..., spacing=...)` and batch-tune air gaps, thickness, dimensions, or panel types with `room_group_edit(action='set_properties', ...)`.\n\
                     4. Evaluate and apply high-payoff suggestions via `apply_planner_tip`, re-running `analyze_room_layout(include_3d_acoustics=true)` to verify progress toward `{target_rt60} s` without over-damping.\n\
                     5. Finish by calling `generate_setup_sheet` (optionally with `compare_snapshot_id` set to the untreated baseline) to deliver a complete installation checklist and panel shopping list."
                ),
            )
        }
        "multi-point-listening-area" => {
            let points = arg_str("points", "3");
            (
                "Guided multi-point listening-area sweep walk and spatially guarded EQ",
                format!(
                    "Run a guided `{points}`-point listening-area measurement walk (typically 3 points: MLP, left, right; or 5 points: MLP, left, right, forward, back):\n\
                     1. Confirm the audio setup, microphone calibration, and listening-area spacing with the user before starting.\n\
                     2. For each point index `i` from 0 to `{points}-1`, instruct the user where to place the mic, WAIT for confirmation, and call `run_measurement(take_kind='point', point_index=i, ...)` to capture that seat.\n\
                     3. After all points are captured, call `get_position_report` to check seat-to-seat consistency, modal variance, and any outlier point that should be re-measured.\n\
                     4. Compute multi-seat-safe correction using `solve_eq(spatial_mode='capz_spatial_guard', ...)` so narrow single-seat dips are not over-boosted across the listening area.\n\
                     5. Export the multi-point response curves with `export_session_csv` and the raw impulse/sweep captures with `export_session_wav`, then summarize the spatial spread and recommended EQ."
                ),
            )
        }
        _ => return Err(format!("unknown prompt: {name}")),
    };

    Ok(json!({
        "description": desc,
        "messages": [{
            "role": "user",
            "content": {
                "type": "text",
                "text": text
            }
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn list_prompts_returns_ten_unique_prompts() {
        let list = list_prompts();
        let prompts = list["prompts"].as_array().expect("prompts array");
        assert_eq!(prompts.len(), 10, "expected 10 guided prompts");

        let mut seen = HashSet::new();
        for prompt in prompts {
            let name = prompt["name"].as_str().expect("prompt name");
            assert!(seen.insert(name.to_string()), "duplicate prompt name: {name}");
            assert!(!prompt["description"].as_str().unwrap_or("").is_empty(), "empty description for {name}");
        }
    }

    #[test]
    fn get_prompt_succeeds_for_every_listed_prompt_and_errors_on_unknown() {
        let list = list_prompts();
        let prompts = list["prompts"].as_array().expect("prompts array");
        for prompt in prompts {
            let name = prompt["name"].as_str().expect("prompt name");
            let res = get_prompt(name, &json!({})).unwrap_or_else(|e| panic!("get_prompt({name}) failed: {e}"));
            assert!(!res["description"].as_str().unwrap_or("").is_empty(), "missing description for {name}");
            let text = res["messages"][0]["content"]["text"].as_str().unwrap_or("");
            assert!(!text.is_empty(), "missing prompt text for {name}");
        }
        assert!(get_prompt("nonexistent-prompt", &json!({})).is_err());
    }
}
