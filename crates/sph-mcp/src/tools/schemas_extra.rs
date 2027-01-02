//! Extra MCP JSON Schema definitions for expanded `room_layout_manage` properties and new
//! SweepSpot parity tools (`room_panel_types`, `room_group_edit`, `room_snapshots`,
//! `render_room_plan`, `export_session_csv`, `generate_setup_sheet`, `export_session_wav`).

use crate::tools::schemas::tool_def;
use serde_json::{json, Map, Value};

fn bay_spec_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "description": "Bay window spec reaching out through one outer wall, or null to clear.",
        "properties": {
            "wall": { "type": "string", "enum": ["front", "back", "left", "right"] },
            "opening": { "description": "Opening width along wall (meters or unit string)." },
            "front": { "description": "Front pane width (meters or unit string; = opening for box bay)." },
            "depth": { "description": "Projection depth outward from wall (meters or unit string)." },
            "offset": { "description": "Center shift along wall from midpoint (meters or unit string)." },
            "head_gap": { "description": "Gap from top of glass to ceiling (meters or unit string)." },
            "glass": { "type": "object", "properties": {
                "double": { "type": "boolean" },
                "drapes": { "type": "string", "enum": ["none", "light", "heavy"] },
                "drapes_closed": { "type": "boolean" },
                "sill": { "type": "number" }
            } }
        }
    })
}

fn notch_spec_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "properties": {
            "width": { "description": "Recess width parallel to wall (meters or unit string)." },
            "depth": { "description": "Recess depth inward from wall (meters or unit string)." },
            "offset": { "description": "Center shift along wall from midpoint (meters or unit string)." }
        }
    })
}

fn insert_live_reload_props(props: &mut Map<String, Value>) {
    if let Value::Object(m) = json!({
        "live_reload": { "type": "boolean", "description": "Live-reload edits in the running SweepSpot desktop app when linked." },
        "switch_tab": { "type": "boolean", "description": "When live-reloading, switch desktop app to Room Planner." },
        "data_dir": { "type": "string", "description": "Optional explicit SweepSpot desktop data folder." },
        "wait_ms": { "type": "integer", "minimum": 0, "maximum": 30000, "description": "Max ms to wait for desktop live-reload ack." }
    }) {
        props.extend(m);
    }
}

fn extend_map(props: &mut Map<String, Value>, val: Value) {
    if let Value::Object(m) = val {
        props.extend(m);
    }
}

fn polygon_edit_properties() -> Value {
    json!({
        "op": { "type": "string", "enum": ["inspect", "move_vertex", "cut_corner", "bevel_corner", "split_edge", "insert_vertex", "delete_vertex", "move_edge", "slide_edge"], "description": "Polygon outline operation for action='edit_polygon'." },
        "vertex_index": { "type": "integer", "minimum": 0, "description": "0-based polygon vertex index." },
        "edge_index": { "type": "integer", "minimum": 0, "description": "0-based polygon edge index." },
        "leg_m": { "type": ["number", "string"], "description": "Chamfer leg length for cut_corner (meters or unit string, default 0.5m)." },
        "delta_out": { "type": ["number", "string"], "description": "Signed outward wall slide distance for move_edge (meters or unit string)." },
        "convert_if_needed": { "type": "boolean", "description": "Convert Rect/L/U/Bay room to a polygon outline automatically (default true)." },
        "snap": { "type": "boolean", "description": "Apply grid/45°/90° vertex snap for move_vertex (default false)." },
        "grid_step_m": { "type": "number", "description": "Snap grid step in meters (default 0.05)." },
        "angle_snap": { "type": "boolean", "description": "Enable 45°/90° angle snapping when snap=true (default true)." }
    })
}

/// Additional `room_layout_manage` input properties for parity with SweepSpot's room planner.
pub fn extra_room_layout_properties() -> Map<String, Value> {
    let mut props = Map::new();
    extend_map(
        &mut props,
        json!({
            "footprint": { "type": "object", "description": "Room floor-plan shape: Rectangle, LShape {corner, cut_width, cut_length}, UShape {side, notch_width, notch_depth, notch_offset?}, or Polygon {verts}. See resource sweepspot://schemas/room for exact JSON." },
            "ceiling": { "type": "object", "description": "Ceiling profile: Flat, Slanted {high_wall, high_height}, Gable {ridge, peak_height}, or DoubleGable {flat_height, slope_run}. See resource sweepspot://schemas/room for exact JSON." },
            "notches": { "type": "object", "description": "Extra rectangular wall notches keyed by wall ('front'|'back'|'left'|'right') -> null or {width, depth, offset?}.", "properties": {
                "front": notch_spec_schema(), "back": notch_spec_schema(),
                "left": notch_spec_schema(), "right": notch_spec_schema()
            } },
            "bay": bay_spec_schema(),
            "bays": { "type": "object", "description": "Additional bay windows keyed by wall ('front'|'back'|'left'|'right') -> null or bay spec.", "properties": {
                "front": bay_spec_schema(), "back": bay_spec_schema(),
                "left": bay_spec_schema(), "right": bay_spec_schema()
            } },
            "name": { "type": ["string", "null"], "description": "Custom display name for speaker, object, or seat (null clears)." },
            "seat_name": { "type": ["string", "null"], "description": "Custom display name for listening seat (null clears)." },
            "stand_disabled": { "type": "boolean", "description": "Hide floor stand under a stand-mount speaker." },
            "stand_height_m": { "type": ["number", "string", "null"], "description": "Custom stand/riser height (meters or unit string; null for auto)." },
            "thickness": { "type": ["number", "string", "null"], "description": "Ceiling panel thickness override (meters or unit string; null for default)." },
            "panel_type": { "type": ["integer", "null"], "minimum": 1, "description": "Custom PanelType ID for treatment objects (null reverts to built-in)." },
            "side_wall": { "type": "boolean", "description": "Place a corner door on the side wall instead of front/back wall." },
            "double_door": { "type": "boolean", "description": "Model a door as a double door." },
            "hinge_flip": { "type": "boolean", "description": "Flip door hinge side." },
            "facing": { "type": ["integer", "string"], "description": "Object facing direction: 0..3 or 'front'|'back'|'left'|'right'." },
            "mount_z": { "type": ["number", "string", "null"], "description": "Bottom elevation for elevated objects such as wall-mounted TV (meters or unit string)." },
            "window": { "type": "object", "description": "Window glazing and drapes spec.", "properties": {
                "double": { "type": "boolean" },
                "drapes": { "type": "string", "enum": ["none", "light", "heavy"] },
                "drapes_closed": { "type": "boolean" },
                "sill": { "type": "number", "description": "Sill height above floor in meters." }
            } },
            "coupled": { "type": "string", "enum": ["free_space", "small_hall", "adjacent_room", "stairwell", "open_plan"], "description": "Adjacent coupled acoustic space behind an opening or open door." },
            "stash_index": { "type": "integer", "minimum": 0, "description": "Index in set_aside stash for action='restore_stashed_speaker'." }
        }),
    );
    extend_map(&mut props, polygon_edit_properties());
    props
}

/// MCP tool schemas for the 7 SweepSpot parity tools.
pub fn extra_tool_schemas() -> Vec<Value> {
    vec![
        room_panel_types_schema(),
        room_group_edit_schema(),
        room_snapshots_schema(),
        render_room_plan_schema(),
        export_session_csv_schema(),
        setup_sheet_schema(),
        export_wav_schema(),
    ]
}

fn room_panel_types_schema() -> Value {
    let mut props = Map::new();
    extend_map(
        &mut props,
        json!({
            "action": { "type": "string", "enum": ["list", "add", "add_basic_diffuser", "update", "duplicate", "delete", "assign", "list_legacy_panels", "upsert_legacy_panel", "remove_legacy_panel"], "description": "add_basic_diffuser adds a ready-made diffuser with typical values (or finds the one there is) and returns its id as added_id." },
            "id": { "type": ["integer", "null"], "minimum": 1, "description": "Custom PanelType ID (null reverts to Built-in on action='assign')." },
            "name": { "type": "string", "description": "Panel type name (must not be 'Built-in' or '+ Basic diffuser', case-insensitive)." },
            "points": { "type": "array", "description": "Third-octave absorption points as [[freq_hz, alpha_or_null], ...] (null clears a non-octave point).", "items": { "type": "array", "items": { "type": ["number", "null"] }, "minItems": 2, "maxItems": 2 } },
            "octave_alpha": { "type": "array", "description": "Six octave-band absorption coefficients [125, 250, 500, 1000, 2000, 4000 Hz].", "items": { "type": "number" }, "minItems": 6, "maxItems": 6 },
            "octave_scattering": { "type": "array", "description": "Optional, for diffusers: six octave-band scattering coefficients (ISO 17497-1, not the diffusion coefficient, range 0..1.5) [125, 250, 500, 1000, 2000, 4000 Hz]; null = the built-in value.", "items": { "type": ["number", "null"] }, "minItems": 6, "maxItems": 6 },
            "object_indices": { "type": "array", "description": "Treatment object indices to assign this panel type to (null id reverts to Built-in).", "items": { "type": "integer", "minimum": 0 } },
            "panel_index": { "type": "integer", "minimum": 0, "description": "Legacy wall panel index (alias: 'index')." },
            "wall": { "type": "string", "enum": ["front", "back", "left", "right"] },
            "at": { "description": "Legacy panel center along wall (meters or unit string)." },
            "width": { "description": "Legacy panel width (meters or unit string)." },
            "wall_coord": { "description": "Optional fixed wall-line coordinate (meters or unit string; alias: 'coord')." }
        }),
    );
    insert_live_reload_props(&mut props);
    tool_def(
        "room_panel_types",
        "Manage custom named acoustic PanelType tables of absorption and, for diffusers, scattering (list/add/update/duplicate/delete/assign to treatment objects) and legacy wall panels on the active room layout.",
        json!({ "type": "object", "properties": props, "required": ["action"] }),
        false, false, false,
    )
}

fn room_group_edit_schema() -> Value {
    let mut props = Map::new();
    extend_map(
        &mut props,
        json!({
            "action": { "type": "string", "enum": ["inspect", "move", "set_properties", "delete", "arrange_grid"] },
            "indices": { "type": "array", "description": "Target object indices in Layout::objects (may be omitted for action='arrange_grid' to target all ceiling panels).", "items": { "type": "integer", "minimum": 0 } },
            "dx": { "description": "Horizontal shift (+right/-left, meters or unit string)." },
            "dy": { "description": "Depth shift (+back/-front, meters or unit string)." },
            "air_gap": { "description": "Air gap behind panel(s) (meters or unit string)." },
            "panel_type": { "type": ["integer", "null"], "minimum": 1, "description": "Custom PanelType ID (null for Built-in)." },
            "thickness": { "type": ["number", "string"], "description": "Panel thickness override (meters or unit string)." },
            "w": { "description": "Width override (meters or unit string)." },
            "d": { "description": "Depth override (meters or unit string)." },
            "h": { "description": "Height override (meters or unit string)." },
            "disabled": { "type": "boolean" },
            "pinned": { "type": "boolean" },
            "rows": { "type": "integer", "minimum": 1, "description": "Grid row count for action='arrange_grid' (default 2)." },
            "spacing": { "type": ["number", "string"], "description": "Gap between grid panels for action='arrange_grid' (meters or unit string, default '15cm')." },
            "long_side_along_length": { "type": "boolean", "description": "Orient panels' long side along room length for action='arrange_grid' (default true)." },
            "centre_x": { "type": ["number", "string"], "description": "Optional grid center X coordinate (meters or unit string)." },
            "centre_y": { "type": ["number", "string"], "description": "Optional grid center Y coordinate (meters or unit string)." },
            "all_ceiling_panels": { "type": "boolean", "description": "Target all ceiling panels automatically for action='arrange_grid' (default false)." }
        }),
    );
    insert_live_reload_props(&mut props);
    tool_def(
        "room_group_edit",
        "Batch-inspect, move, update properties (dimensions, air_gap, thickness, panel_type, pinned, disabled), arrange ceiling panels in a grid (indices optional when using all_ceiling_panels: true or all ceiling panels), or delete multiple room objects in one atomic edit.",
        json!({ "type": "object", "properties": props, "required": ["action"] }),
        false, false, false,
    )
}

fn room_snapshots_schema() -> Value {
    let mut props = Map::new();
    extend_map(
        &mut props,
        json!({
            "action": { "type": "string", "enum": ["list", "save", "update", "load", "rename", "duplicate", "delete", "set_pinned_compare", "compare"] },
            "id": { "type": ["string", "null"], "description": "Snapshot ID for update/load/rename/duplicate/delete/set_pinned_compare (null clears pinned comparison on set_pinned_compare)." },
            "id_a": { "type": "string", "description": "Baseline snapshot ID for compare (or use 'id')." },
            "id_b": { "type": "string", "description": "Second snapshot ID for compare (omit to compare against the live active layout)." },
            "name": { "type": "string", "description": "Snapshot display name for save/rename/duplicate." },
            "pin_compare": { "type": "boolean", "description": "Pin/unpin snapshot as the A/B comparison baseline." }
        }),
    );
    insert_live_reload_props(&mut props);
    tool_def(
        "room_snapshots",
        "Save, load, rename, duplicate, delete, pin for A/B comparison, and acoustically compare saved Room Planner snapshots (compatible with the desktop app's snapshot store).",
        json!({ "type": "object", "properties": props, "required": ["action"] }),
        false, false, false,
    )
}

fn render_room_plan_schema() -> Value {
    tool_def(
        "render_room_plan",
        "Render a clean 2D top-down SVG floor plan of the active 3D Room Planner layout (walls, bays, notches, doors, windows, furniture, treatment panels, speakers, listening seat, dimensions, labels, and optional first-order reflections).",
        json!({ "type": "object", "properties": {
            "include_reflections": { "type": "boolean", "description": "Draw first-order wall reflection rays (default true)." },
            "include_dimensions": { "type": "boolean", "description": "Draw room and wall-distance dimensions (default true)." },
            "include_labels": { "type": "boolean", "description": "Draw speaker, object, and seat labels (default true)." },
            "width_px": { "type": "integer", "minimum": 320, "maximum": 2000, "description": "SVG viewport width in pixels (default 800)." },
            "theme": { "type": "string", "enum": ["dark", "light"], "description": "Color theme (default light)." },
            "output_path": { "type": "string", "description": "Optional file path to write the rendered .svg." },
            "format": { "type": "string", "enum": ["svg", "png", "both"], "description": "Output format: 'svg' (default), 'png' (inline PNG image block), or 'both'." },
            "include_png": { "type": "boolean", "description": "Attach an inline PNG image block (default false; forced true for format='png' or 'both')." },
            "include_svg": { "type": "boolean", "description": "Include raw SVG markup in the JSON response (default true for svg/both, false for png)." },
            "sync_desktop": { "type": "boolean", "description": "Sync with the running SweepSpot desktop app before rendering (default true)." },
            "data_dir": { "type": "string", "description": "Optional explicit SweepSpot desktop data folder." }
        } }),
        true, false, true,
    )
}

fn export_session_csv_schema() -> Value {
    tool_def(
        "export_session_csv",
        "Export per-frequency acoustic response curves from either a measured session position or the active 3D Room Planner layout to CSV.",
        json!({ "type": "object", "properties": {
            "source": { "type": "string", "enum": ["measured", "planner"], "description": "Source data (default measured)." },
            "position": { "description": "0-based position index or name when source='measured' (default latest)." },
            "output_path": { "type": "string", "description": "Optional file path to write the CSV." },
            "include_content": { "type": "boolean", "description": "Include CSV text in the JSON response (default true when output_path is omitted, false when output_path is provided)." },
            "crossover_hz": { "type": ["number", "null"], "description": "Optional LR24 crossover Hz." },
            "crossover_mode": { "type": "string", "enum": ["lr24_both", "mains_full_range"] },
            "eq_plan": { "type": "string", "enum": ["none", "cut_only", "full"] },
            "bass_shelf_db": { "type": "number" },
            "rating_min_hz": { "type": "number" },
            "rating_max_hz": { "type": "number" }
        } }),
        false,
        false,
        true,
    )
}

fn setup_sheet_schema() -> Value {
    tool_def(
        "generate_setup_sheet",
        "Generate a printable room setup sheet and acoustic treatment shopping list (dimensions, speaker/sub/seat coordinates, optional snapshot A/B comparison, and measured metrics) as Markdown and/or JSON.",
        json!({ "type": "object", "properties": {
            "compare_snapshot_id": { "type": "string", "description": "Optional snapshot ID to compare against the active layout." },
            "data_dir": { "type": "string", "description": "Optional explicit SweepSpot desktop data folder." },
            "position": { "description": "Optional 0-based measured session position index or name." },
            "units": { "type": "string", "enum": ["metric", "imperial"], "description": "Display unit system (default metric)." },
            "include_markdown": { "type": "boolean", "description": "Include rendered Markdown text in the JSON response." },
            "output_path": { "type": "string", "description": "Optional file path (.md or .json) to write the setup sheet." },
            "sync_desktop": { "type": "boolean", "description": "Sync with the running SweepSpot desktop app before generating." }
        } }),
        false,
        false,
        true,
    )
}

fn export_wav_schema() -> Value {
    tool_def(
        "export_session_wav",
        "Export captured measurement impulses or sweeps from a session position/take to WAV files.",
        json!({ "type": "object", "properties": {
            "position": { "description": "0-based position index or name (default latest)." },
            "take_index": { "type": "integer", "minimum": 0, "description": "0-based take index within the position." },
            "channels": { "type": "array", "description": "Optional subset of 0-based channel indices to export.", "items": { "type": "integer", "minimum": 0 } },
            "output_dir": { "type": "string", "description": "Directory where exported .wav files will be written." },
            "stem": { "type": "string", "description": "Filename stem prefix for exported .wav files." },
            "normalize": { "type": "boolean", "description": "Peak-normalize exported WAV files (default false)." }
        } }),
        false,
        false,
        true,
    )
}
