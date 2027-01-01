# SweepSpot MCP Server

Control SweepSpot directly from **Claude Desktop**, **Claude Code**, **Cursor**, **OpenAI Codex CLI**, **VS Code**, **Windsurf**, **T3 Code**, or any Model Context Protocol (MCP) client — using plain English.

SweepSpot's MCP server is **built directly into the SweepSpot app** (`sweepspot --mcp --stdio`) and is also available as a standalone headless binary (`sweepspot-mcp --stdio`). It is **100% hardware-agnostic** — working with any speaker/subwoofer layout (2.0, 2.1, 2.2, 5.1, 7.2), any measurement microphone, and any DSP or AVR platform on Windows, macOS, and Linux.

---

## Automatic 1-Click Install (Recommended)

No terminal commands, no manual JSON editing, and no extra downloads required:

1. Open **SweepSpot** and click **MCP** in the top bar (or press **`Ctrl+6`**).
2. SweepSpot automatically verifies the built-in MCP server with a live JSON-RPC self-test (`VERIFIED LIVE · 35 tools · 9 resources · 10 prompts`) and detects every AI client installed on your computer.
3. Click **`Install`** next to your client — or **`Install to all detected`** to configure all of them at once.
4. Restart your AI client, copy a starter prompt from Step 3 of the MCP tab, and paste it into chat!

### How the In-App Installer Stays Safe & Reliable
- **Zero extra binaries to hunt down:** Every official SweepSpot download already embeds the full headless MCP server (`sweepspot --mcp --stdio`). If you also installed the standalone `sweepspot-mcp` binary, SweepSpot detects and uses it automatically.
- **Atomic writes + automatic backups:** Before modifying any client config (`claude_desktop_config.json`, `~/.claude.json`, `~/.cursor/mcp.json`, `~/.codex/config.toml`, VS Code `mcp.json`, Windsurf `mcp_config.json`), SweepSpot saves a `*.sweepspot.bak` backup, writes via temp file + `fsync` + atomic rename, and reads the file back to verify it.
- **Preserves all existing settings:** Only the `sweepspot` entry is added, updated, or removed (`Uninstall`). Malformed JSON files are never overwritten.
- **Live Self-Test:** Click **Test Server** anytime to verify the exact registered command responds to `initialize`, `tools/list`, and `resources/list` in safe demo mode.

---

## Just Talk Naturally — Real Examples

You never need to remember tool names or file paths. Just talk naturally:

- **Sync straight from the SweepSpot GUI:**
  > *"I configured the Room Planner and Measure Setup in SweepSpot exactly how my room is set up — can we run the tests now?"*
  - Calls `sync_desktop_app_state(action="pull")` automatically to load your live `planner.json`, `settings.json` (mic, output device, calibration file, speaker roles, crossover), and `autosave.sphs`.
- **Open SweepSpot & navigate straight to the Room Planner:**
  > *"Open SweepSpot and show me the Room Planner in 3D"*
  - Calls `sync_desktop_app_state(action="show_app", tab="planner", room_view="3d")` — focuses the running window (or launches `sweepspot` automatically if closed), syncs your active room layout, and switches directly to the Room Planner.
- **Natural room sizing & live speaker moves with acoustic distance/delay confirmation:**
  > *"My room height is 236 cm"* — or *"I moved my left speaker 20 cm farther from the front wall toward the middle of the room, confirm it"*
  - Automatically hands over your live `planner.json`, parses natural units (`236cm`, `2.3 meters`, `7 ft 9 in`, `20cm`), updates the running Room Planner immediately, and computes the exact geometric radial distance & arrival delay shift to the listening seat. Running `run_measurement(mode="single_anchored", ...)` (or a full sweep) verifies the physical move acoustically against the unmoved anchor speaker (`move_verification.expectation_check.verdict`: `confirmed`, `close_with_offset`, `opposite_direction`, or `mic_moved`).
- **Actionable subwoofer setup advice (measured or simulated):**
  > *"How should I configure my subwoofer?"*
  - Calls `recommend_crossover(source="auto")` and `align_subwoofers(source="auto")` — works on both real measurements and the 3D Room Planner, returning exact AVR/DSP settings (mains Small/Large, crossover Hz, AVR distance, delay ms, gain trim) and subwoofer plate-amp knob settings (LPF bypass/Hz, 0°/180°/continuous phase, volume trim).
- **Live-reload any file into the running SweepSpot app (zero restart):**
  > *"Load `/path/to/living-room.sphroom` in SweepSpot"* — or *"Open `my-takes.sphs` in the app"* — or *"Load my UMIK-1 calibration file into SweepSpot."*
  - Calls `sync_desktop_app_state(action="load_file", path=...)` (or passes `live_reload=true` to `room_layout_manage`, `session_manage`, `load_calibration`, or `hardware_profile_manage`). The running SweepSpot window detects the request automatically, loads the file into the live UI (pushing the previous room onto Undo / archiving the previous session safely), and sends back a verified acknowledgement without restarting. Calling `sync_desktop_app_state(action="push")` also live-reloads your edited layout or session directly into the open window.
- **Interactive single-speaker placement walk:**
  > *"Let's do a series of measurements on the left speaker only while I move it incrementally 10 cm from the front wall and side wall."*
  - Sweeps only the moved speaker (or uses `single_anchored` mode for exact distance tracking), waits for your `"ready"` between moves, logs exact wall distances (`position_name`, `note`, and `planner_move`), and compares SBIR dips, bass roughness, and score delta after every step.
- **Deploy EQ live & re-measure to confirm:**
  > *"Load the EQ into EqualizerAPO and run the measurements again to confirm."*
  - Calls `dsp_deploy(action="apply")` (writing `sweepspot_eqapo.txt` + atomic `Include:` hook into EqualizerAPO's `config.txt` with `.sweepspot.bak` backup — or PipeWire/CamillaDSP on Linux/macOS), runs a verification sweep, and compares Before vs After EQ!

---

## Manual Setup (Other MCP Clients or Headless Servers)

Both forms are identical — use `sweepspot --mcp --stdio` with the regular desktop app binary, or `sweepspot-mcp --stdio` with the standalone headless binary (`cargo build --release -p sph-mcp`):

#### Claude Desktop (`claude_desktop_config.json`)
```json
{
  "mcpServers": {
    "sweepspot": {
      "command": "/path/to/sweepspot",
      "args": ["--mcp", "--stdio"]
    }
  }
}
```

#### Claude Code (CLI)
```bash
claude mcp add --transport stdio sweepspot -- /path/to/sweepspot --mcp --stdio
```

#### Cursor (`~/.cursor/mcp.json`)
```json
{
  "mcpServers": {
    "sweepspot": {
      "command": "/path/to/sweepspot",
      "args": ["--mcp", "--stdio"]
    }
  }
}
```

#### OpenAI Codex CLI (`~/.codex/config.toml`)
```toml
[mcp_servers.sweepspot]
command = "/path/to/sweepspot"
args = ["--mcp", "--stdio"]
```

#### VS Code (`User/mcp.json` or `.vscode/mcp.json`)
```json
{
  "servers": {
    "sweepspot": {
      "type": "stdio",
      "command": "/path/to/sweepspot",
      "args": ["--mcp", "--stdio"]
    }
  }
}
```

#### T3 Code / Windsurf / Generic MCP Host
```json
{
  "name": "sweepspot",
  "command": "/path/to/sweepspot",
  "args": ["--mcp", "--stdio"]
}
```

> **Want to practice without a microphone or live audio?** Toggle **`--demo-only`** in the in-app MCP tab (or append `"--demo-only"` to `args`). SweepSpot blocks all physical audio hardware and runs on its built-in physically simulated 2.0, 2.1, and 5.1 demo rooms.

---

## Describing Your Hardware (Universal Rig Spec)

SweepSpot MCP has **zero hardcoded speakers, subwoofers, amplifiers, or DSP assumptions**. You can describe your rig in plain English in chat, OR click **Create `hardware-profile.json`** in SweepSpot's MCP tab and attach it via `--hardware`:

```json
{
  "name": "My Living Room 2.1",
  "dsp_target": "equalizer_apo",
  "sample_rate_hz": 48000,
  "peq_band_limit": 10,
  "supports_fir": false,
  "max_fir_taps": null,
  "supports_mimo": false,
  "supports_delay": true,
  "max_delay_ms": 20.0,
  "supports_polarity_invert": true,
  "supports_continuous_phase": false,
  "crossover_in_hardware": true,
  "default_crossover_hz": 80.0,
  "speakers": [
    { "channel": 0, "role": "left",  "label": "Left Main",   "kind": "stand_mount", "f3_low_hz": 55 },
    { "channel": 1, "role": "right", "label": "Right Main",  "kind": "stand_mount", "f3_low_hz": 55 },
    { "channel": 2, "role": "sub",   "label": "Subwoofer 1", "f3_low_hz": 24 }
  ],
  "routing": {
    "input_id": null,
    "output_id": null,
    "calibration_path": "/path/to/mic_calibration.txt",
    "channels": null,
    "roles": { "0": "left", "1": "right", "2": "sub" }
  }
}
```

When a hardware profile is active, SweepSpot MCP automatically:
- Uses your `routing` defaults (`input_id`, `output_id`, `channels`, `roles`, and `calibration_path`) when omitted from `run_measurement`.
- Enforces your `peq_band_limit` and `max_fir_taps` in `solve_eq`, and warns if FIR or MIMO ART is requested on IIR-only hardware.
- Defaults `export_eq` to your `dsp_target` (`pipewire`, `camilladsp`, `equalizer_apo`, `minidsp`, `rew`, `fir_wav`, or `peq_summary`).
- Optionally pushes speaker cabinet sizes, woofer height, and `default_crossover_hz` straight into the 3D Room Planner (`action: "apply_to_planner"`).

### Common Hardware Archetypes

| Setup | `dsp_target` | `peq_band_limit` | `supports_fir` / `supports_mimo` |
|---|---|---|---|
| **Windows PC + EqualizerAPO** | `equalizer_apo` | `null` (unlimited) | `true` / `false` |
| **Linux PipeWire `filter-chain`** | `pipewire` | `null` (unlimited) | `true` / `true` |
| **CamillaDSP (Linux / macOS / Raspberry Pi)** | `camilladsp` | `null` (unlimited) | `true` / `true` |
| **Hardware 2x4 / multi-sub DSP (miniDSP)** | `minidsp` | `10` | `false` (or `true` on HD/Flex) / `false` |
| **AVR / Integrated Amp / Streamer PEQ** | `peq_summary` or `rew` | `5`–`10` | `false` / `false` |
| **Subwoofer Plate Amp PEQ** | `peq_summary` | `3` | `false` / `false` |

---

## CLI Options

```
sweepspot --mcp [OPTIONS]      # Built into the desktop app binary (zero GUI launched)
sweepspot-mcp [OPTIONS]        # Standalone headless binary

  --stdio               Run JSON-RPC 2.0 MCP server over stdin/stdout (default)
  --demo-only           Block all physical audio hardware (built-in demo rooms only)
  --hardware <PATH>     Pre-load a universal hardware profile .json file on startup
  --data-dir <DIR>      Default directory for saved sessions and exported DSP files
  --session <PATH>      Pre-load a SweepSpot .sphs measurement session on startup
  --room <PATH>         Pre-load a .sphroom or planner.json room layout on startup
  --cal <PATH>          Pre-load a microphone calibration .txt file on startup
  -V, --version         Print version and exit
  -h, --help            Print help and exit
```

---

## Safety Guardrails

- **Sweep level protection:** Defaults to `-18 dBFS`. Levels above `-6 dBFS` are rejected unless `force_loud: true` is explicitly passed; levels above `-1 dBFS` are always rejected.
- **Automatic media pause/resume:** Active media players are paused via an RAII guard before capture and guaranteed to resume when the sweep finishes or fails.
- **Zero-hardware sandbox (`--demo-only`):** Disallows every physical audio device and allows only SweepSpot's simulated rooms (`demo:simulated`, `demo:simulated-2.1-shared`, `demo:simulated-5.1`).
- **Atomic file writes & full GUI compatibility:** `.sphs` sessions, `.sphroom` layouts, and hardware profiles write atomically and open natively in the SweepSpot desktop app.
- **Panic-safe JSON-RPC loop:** Tool calls run inside `catch_unwind` and sanitize non-finite floats so the server never drops the stdio connection.

---

## Tool Reference (35 Tools)

### Desktop App Sync, Hardware Profile, Devices & Calibration
| Tool | Purpose |
|---|---|
| `sync_desktop_app_state` | `inspect`, `pull`, `push`, `load_file`, `show_app`, or `capture_ui` — launch/focus SweepSpot (or switch an open window into Demo Mode with `demo=true`), deep-navigate Room Planner (`room_view`, `map_overlay`, `map_freq_hz`), Measure (`position`, `compare_position`, `graph_tab`), Tune (`tune_source`), and Sound Lab (`soundlab_lab`), capture live UI state + optional `DebugSnapshot` JSON & PNG window screenshot, sync `autosave.sphs`/`autosave-demo.sphs` and live EQ (`include_eq=true`), patch Measure `settings.json`, and live-reload files without restarting. |
| `hardware_profile_manage` | `get`, `set`, `update`, `load`, `save`, `clear`, `apply_to_planner`, or fetch a starter `template` for any rig. |
| `list_audio_devices` | List OS input/output devices, auto-suggested measurement mic, warnings, and built-in demo IDs. |
| `check_mic_level` | Passive ambient SPL/RMS/clipping check, or active band-limited pink-noise level check. |
| `load_calibration` | Load a calibration `.txt` file (standard USB mic header or generic 2-column Hz/dB) or inline text. |
| `run_signal_chain_check` | Probe playback/mic chain at `-10/-20 dB` to detect hidden AGC, Dynamic EQ, compression, or clipping. |
| `audition_eq` | Real-time pink-noise auditioning of solved EQ with live A/B bypass. |

### Measurements & Sessions (`.sphs`)
| Tool | Purpose |
|---|---|
| `session_manage` | `summary`, `new`, `open`, `save`, rename/annotate/hide/delete positions or takes, `batch_set_hidden` / `batch_delete_positions`, set manual sub tunes or room geometry. |
| `demo_room_control` | Control SweepSpot's built-in simulated room (reset seed, random or deterministic speaker moves, explicit `set_speaker_pos`, offset mic with unit strings, mute shared sub, `sync_from_planner` / `sync_to_planner` with the 3D Room Planner), mirrored live into any running SweepSpot GUI. |
| `run_measurement` | Synchronized multi-channel log-sine sweeps (`full`, `fast_tail`, `single_anchored`), optional `preflight_check=true` passive mic check, per-channel failure diagnostics, `notifications/progress` + `notifications/cancelled` support, clock-drift correction, deconvolution, session autosave, and automatic lightweight delta live-reload (+ optional settings mirroring) to a running SweepSpot desktop app. |
| `extract_shared_sub` | Coherently extract a virtual subwoofer response from two stereo 2.1 passes (sub off vs sub on). |

### Analysis, Crossover & Alignment
| Tool | Purpose |
|---|---|
| `get_position_report` | Full metrics, score breakdown, warnings, crossover/room tips, group delay, ringing decay, compact curves, and optional inline PNG chart (`include_png=true`). |
| `compare_positions` | Rank all measured positions and run A-vs-B comparison with uncertainty margins. |
| `recommend_crossover` | Evaluate candidate crossover frequencies (with LR24 or mains-full-range modes) and return the best match. |
| `align_subwoofers` | Jointly optimize delay, polarity, phase, and trim gain for single or multi-sub setups (optional save to position). |
| `analyze_bass_breakdown` | Phase-accurate complex summation showing per-component curves, constructive/cancellation bands, and total bass. |
| `fit_room_from_measurement` | Fit effective RT60 and calibration offset from a real measurement, return `sim_vs_measured` correlation/RMS/band errors and config mismatch diagnostics (`include_sim_vs_measured=true`), and optionally calibrate the 3D Room Planner. |

### Room EQ, MSO, FIR, MIMO ART & Export
| Tool | Purpose |
|---|---|
| `solve_eq` | Synthesize **Auto PEQ**, **Multi-Sub MSO**, **Mixed-Phase FIR+IIR**, or **MIMO ART** (Toole-safe Schroeder ceiling + hardware limits), stream progress updates, push the solved EQ live into the running SweepSpot `EQ & DSP` tab, and optionally attach an inline Before/After/Target PNG chart (`include_png=true`). |
| `modify_and_evaluate_eq` | Edit shared/per-channel filters, delays, gains, polarity, or bypass and re-evaluate exact before/after metrics. |
| `export_eq` | Export to **PipeWire `filter-chain`** (`.conf` + convolver WAVs + optional `combine-stream`), **CamillaDSP YAML**, **EqualizerAPO**, **miniDSP biquads**, **REW PEQ**, **32-bit float FIR WAV**, or **PEQ summary**. |
| `export_session_csv` | Export predicted planner or measured frequency-response curves to CSV. |
| `export_session_wav` | Export captured per-speaker impulse responses from a session position/take to 32-bit IEEE float WAV files (with optional peak normalization). |

### 3D Room Planner (`.sphroom`)
| Tool | Purpose |
|---|---|
| `room_layout_manage` | `get`, `load`, `save`, `preset`, `update_room` (unit-aware `236cm` / `2.3 meters`, notches, bays, polygons, slanted/gable ceilings), `edit_polygon` (`inspect`/`move_vertex`/`cut_corner`/`split_edge`/`delete_vertex`/`move_edge`), `switch_speaker_preset` (preserving furniture), `move_speaker` / `move_seat`, `undo`/`redo`, `duplicate_object`, `set_seat_name`, `restore_stashed_speaker`, edit speakers, furniture, doors, windows, and panels with automatic live GUI sync. |
| `room_panel_types` | Manage custom absorption curves and diffuser scattering values (`PanelType`), add a ready-made diffuser (`add_basic_diffuser`) and assign them to treatment objects, plus legacy wall panel CRUD. |
| `room_group_edit` | Inspect, move, batch-edit (`air_gap`, `panel_type`, `thickness`, size, height, `pinned`/`disabled`), `arrange_grid` (ceiling panel grids, `indices` optional with `all_ceiling_panels: true`), or delete multiple room objects together. |
| `room_snapshots` | Save, list, update, load, rename, duplicate, delete, pin, and compare persistent room layout snapshots (`snapshots.json`), live-syncing snapshot index and pinned comparisons with the running SweepSpot GUI. |
| `render_room_plan` | Render the active room layout as a self-contained SVG top-down floor plan and/or inline PNG image (`format="svg"|"png"|"both"`, `include_png=true`) with geometry summary. |
| `generate_setup_sheet` | Generate a printable metric or imperial room setup sheet and treatment shopping list (optional snapshot A/B comparison and measured metrics) as Markdown and/or JSON. |
| `analyze_room_layout` | Modal bass analysis, axial/tangential/oblique modes, SBIR nulls, early reflections, 3D stochastic acoustics, RT60, and actionable tips. |
| `auto_place_layout` | Optimize speaker, subwoofer, seat, and acoustic panel placement respecting pinned items and furniture. |
| `evaluate_candidate_positions` | Batch-test practical real-world spots (corners, walls, stands) and rank them by acoustic score. |
| `compute_room_heatmap` | Compute 2D horizontal (`view='top'`) or vertical cross-section (`view='side'`, `axis='x'|'y'`, `slice_pos_m`) placement/clarity/frequency heatmaps with optional inline colormap PNG (`include_png=true`), cancellation support, and top distinct spots. |
| `apply_planner_tip` | Preview or apply any actionable acoustic tip directly to the layout. |

### Live DSP Deploy & Verification
| Tool | Purpose |
|---|---|
| `dsp_deploy` | `status`, `apply`, `bypass`, or `remove` solved EQ directly into **EqualizerAPO** (Windows `config.txt` hot-reload), **PipeWire `filter-chain`** (Linux), or **CamillaDSP** with atomic backups for closed-loop confirmation sweeps. |
| `pipewire_control` | `list_sinks_and_sources`, `check_gain_staging`, `inspect_filter_node`, `set_params`, `toggle_eq_bypass`, `fix_gain_staging`, `deploy_config` (gracefully reports unavailable on non-PipeWire systems). |

---

## Resources & Guided Prompts

- **Resources (`resources/read`):** `sweepspot://status`, `sweepspot://desktop`, `sweepspot://hardware`, `sweepspot://devices`, `sweepspot://session/current`, `sweepspot://room/current`, `sweepspot://eq/current`, `sweepspot://schemas/room`, `sweepspot://room/preview.svg`.
- **Guided Prompts (`prompts/get`):** `calibrate-stereo-sub`, `configure-subwoofer`, `optimize-room-placement`, `design-mimo-art`, `verify-pipewire-rig`, `guided-speaker-walk`, `apply-eq-and-verify`, `build-room-from-scratch`, `treat-room-acoustics`, `multi-point-listening-area`.

---

## Troubleshooting

- **Client doesn't show SweepSpot after clicking Install:** Restart the AI client (most MCP hosts only read their config on startup), or click **Test Server** in SweepSpot's MCP tab to confirm the live handshake passes.
- **SweepSpot says "running from a temporary folder":** Move the `sweepspot` executable out of your zip/temp folder into a permanent folder first, then click **Update** in the MCP tab.
- **No audio devices or mic appears silent:** Check OS microphone permissions (macOS Privacy & Security → Microphone; Windows Microphone privacy; Linux PipeWire/PulseAudio input volume), then run `check_mic_level`.
- **Want to inspect what the AI measured?** Ask the AI *"load that session in SweepSpot"* (calls `sync_desktop_app_state(action="load_file")` or `action="push"` to live-reload directly in the running window without restarting), or open any `.sphs` / `.sphroom` file manually in SweepSpot.

---

## Dev Notes (EQ Tuning Workflow & Known Limitations)

- **Always measure through the applied EQ/DSP when tuning EQ:** During iterative EQ tuning on Linux/PipeWire, run verification sweeps through the active DSP sink (e.g., `kef_svs_2_1_crossover`), **not** the raw bypass bridge (e.g., `combine_kef_svs_4ch`). Use the raw bridge only when capturing an initial un-EQ'd baseline (with hardware sub LPF/PEQ turned off).
- **Live-reload session efficiency & acks:** `run_measurement` automatically pushes a lightweight incremental take delta (`AppendTakeDelta`) plus optional mirrored settings to a running SweepSpot desktop app without re-parsing the full `autosave.sphs`. Full session reloads default to `wait_ms = 15000` (configurable up to `30000`) and emit an immediate `"accepted"` acknowledgement before background re-analysis completes (pass `wait_for_complete: false` to return immediately on acceptance).
- **Measure Setup settings sync:** `sync_desktop_app_state(action="push")` supports `settings` (`input_id`, `output_id`, `enabled_channels`, `roles`, `stereo_sub`, `crossover_hz`, `crossover_auto`, `crossover_mode`, `bass_shelf_db`) and `include_settings: true` to patch `settings.json` and update the running GUI live. `run_measurement` also mirrors measured rig settings automatically (`sync_settings`).
- **Known minor bugs observed in testing:**
  - `run_measurement` / `recommend_crossover` can falsely warn `bass_management_suspected` (`r = 0.95`) when mains and sub share a strong room mode at the seat.
  - `run_measurement` lacks a pre-sweep sink-volume / gain-staging check and per-channel `sweep_max_hz` (`preflight_check` is now available).
  - Standalone subwoofer scoring penalizes an intentionally low-passed sub even when `analyze_bass_breakdown` shows positive coherent summation.
  - `dsp_deploy` writes its own `sweepspot*.conf` rather than merging into an existing custom PipeWire filter-chain.
