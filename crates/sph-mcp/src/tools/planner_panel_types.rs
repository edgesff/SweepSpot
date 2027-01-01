//! Custom panel-type (`PanelType`) and legacy wall-panel CRUD for MCP tools.

use crate::state::ServerState;
use crate::tools::helpers::{opt_length_m, opt_str, opt_usize, parse_length_m_value, req_str};
use crate::tools::planner_geometry::{parse_wall, sanitize_and_diff};
use crate::tools::planner_items::{parse_indices, parse_opt_panel_type, parse_u32_arg};
use serde_json::{json, Value};
use sph_core::acoustics::{BANDS_HZ, NB};
use sph_core::panel_type::{PANEL_TYPE_ALPHA_RANGE, PANEL_TYPE_HZ, PANEL_TYPE_OCTAVE_POINTS};
use sph_core::planner::{Panel, PANEL_WIDTH_M};

fn find_hz_index(hz: f64) -> Result<usize, String> {
    if !hz.is_finite() || hz <= 0.0 {
        return Err(format!("invalid frequency {hz} Hz"));
    }
    PANEL_TYPE_HZ
        .iter()
        .position(|&c| (hz / c).ln().abs() < 0.06)
        .ok_or_else(|| format!("frequency {hz} Hz not in PANEL_TYPE_HZ"))
}

fn apply_panel_type_values(state: &mut ServerState, id: u32, args: &Value) -> Result<(), String> {
    if let Some(oa) = args.get("octave_alpha").and_then(Value::as_array) {
        if oa.len() != PANEL_TYPE_OCTAVE_POINTS.len() {
            return Err(format!("'octave_alpha' must have {} entries (125..4000 Hz)", PANEL_TYPE_OCTAVE_POINTS.len()));
        }
        for (&pt_idx, v) in PANEL_TYPE_OCTAVE_POINTS.iter().zip(oa) {
            let a = v.as_f64().ok_or("octave_alpha entries must be numbers")?;
            if !state.layout.set_panel_type_point(id, pt_idx, Some(a)) {
                return Err(format!(
                    "alpha {a} out of range {:?} at {} Hz",
                    PANEL_TYPE_ALPHA_RANGE, PANEL_TYPE_HZ[pt_idx]
                ));
            }
        }
    }
    if let Some(pts) = args.get("points").and_then(Value::as_array) {
        for (i, item) in pts.iter().enumerate() {
            let pair = item
                .as_array()
                .filter(|p| p.len() == 2)
                .ok_or_else(|| format!("points[{i}] must be [hz, alpha|null]"))?;
            let pt_idx = find_hz_index(pair[0].as_f64().ok_or("point frequency must be a number")?)?;
            let val = if pair[1].is_null() {
                None
            } else {
                Some(pair[1].as_f64().ok_or("point alpha must be a number or null")?)
            };
            if !state.layout.set_panel_type_point(id, pt_idx, val) {
                return Err(format!(
                    "rejected {val:?} at {} Hz (range {:?}; octaves required)",
                    PANEL_TYPE_HZ[pt_idx], PANEL_TYPE_ALPHA_RANGE
                ));
            }
        }
    }
    if let Some(os) = args.get("octave_scattering").filter(|v| !v.is_null()) {
        let os = os.as_array().ok_or("'octave_scattering' must be a list")?;
        if os.len() != NB {
            return Err(format!("'octave_scattering' must have {NB} entries (125..4000 Hz)"));
        }
        for (band, v) in os.iter().enumerate() {
            let s = match v {
                Value::Null => None,
                v => Some(v.as_f64().ok_or("octave_scattering entries must be numbers or null")?),
            };
            if !state.layout.set_panel_type_scattering(id, band, s) {
                return Err(format!("scattering {v} out of range {PANEL_TYPE_ALPHA_RANGE:?} at {} Hz", BANDS_HZ[band]));
            }
        }
    }
    Ok(())
}

fn serialize_panel_types(state: &ServerState) -> Value {
    let list: Vec<Value> = state
        .layout
        .panel_types
        .iter()
        .map(|t| {
            let points: Vec<Value> =
                PANEL_TYPE_HZ.iter().zip(t.alpha).filter_map(|(&hz, a)| a.map(|v| json!([hz, v]))).collect();
            json!({
                "id": t.id,
                "name": t.name,
                "label": t.label(),
                "users": state.layout.panel_type_users(t.id),
                "is_valid": t.is_valid(),
                "octave_alpha": t.octave_alpha(),
                "points": points,
                "octave_scattering": t.scattering
            })
        })
        .collect();
    json!({ "hz_grid": PANEL_TYPE_HZ, "panel_types": list })
}

pub fn room_panel_types(state: &mut ServerState, args: &Value) -> Result<Value, String> {
    match opt_str(args, "action").unwrap_or("list").to_ascii_lowercase().as_str() {
        "list" => Ok(serialize_panel_types(state)),
        "add" => {
            let id = state.layout.add_panel_type(opt_str(args, "name").unwrap_or(""));
            if let Err(e) = apply_panel_type_values(state, id, args) {
                state.layout.delete_panel_type(id);
                return Err(e);
            }
            let mut out = serialize_panel_types(state);
            out["added_id"] = json!(id);
            Ok(out)
        }
        "add_basic_diffuser" => {
            let id = state.layout.add_basic_diffuser();
            let mut out = serialize_panel_types(state);
            out["added_id"] = json!(id);
            Ok(out)
        }
        "update" => {
            let prev = state.layout.clone();
            let res = (|| {
                let id = parse_u32_arg(args, "id", "update")?;
                if state.layout.panel_type(id).is_none() {
                    return Err(format!("unknown panel_type id {id}"));
                }
                if let Some(name) = opt_str(args, "name") {
                    if !state.layout.rename_panel_type(id, name) {
                        return Err(format!("cannot rename panel_type {id} to '{name}'"));
                    }
                }
                apply_panel_type_values(state, id, args)?;
                let mut out = serialize_panel_types(state);
                out["updated_id"] = json!(id);
                Ok(out)
            })();
            if res.is_err() {
                state.layout = prev;
            }
            res
        }
        "duplicate" => {
            let id = parse_u32_arg(args, "id", "duplicate")?;
            let new_id = state.layout.duplicate_panel_type(id).ok_or_else(|| format!("unknown panel_type id {id}"))?;
            let mut out = serialize_panel_types(state);
            out["duplicated_id"] = json!(new_id);
            Ok(out)
        }
        "delete" => {
            let id = parse_u32_arg(args, "id", "delete")?;
            let affected = state.layout.panel_type_users(id);
            if !state.layout.delete_panel_type(id) {
                return Err(format!("unknown panel_type id {id}"));
            }
            let mut out = serialize_panel_types(state);
            out["deleted_id"] = json!(id);
            out["affected_objects"] = json!(affected);
            Ok(out)
        }
        "assign" => {
            let indices =
                parse_indices(args, if args.get("object_indices").is_some() { "object_indices" } else { "indices" })?;
            let pt_id = parse_opt_panel_type(args.get("id").ok_or("assign requires 'id' (integer or null)")?)?;
            if pt_id.is_some_and(|pid| state.layout.panel_type(pid).is_none()) {
                return Err(format!("unknown panel_type id {}", pt_id.unwrap()));
            }
            for &idx in &indices {
                let obj = state.layout.objects.get(idx).ok_or_else(|| format!("object index {idx} out of range"))?;
                if !obj.kind.is_treatment() {
                    return Err(format!("object[{idx}] ({:?}) is not a treatment object", obj.kind));
                }
            }
            for &idx in &indices {
                state.layout.set_object_panel_type(idx, pt_id);
            }
            Ok(json!({ "assigned_id": pt_id, "object_indices": indices }))
        }
        "list_legacy_panels" => Ok(json!({ "panels": state.layout.panels })),
        "upsert_legacy_panel" => {
            let wall = parse_wall(req_str(args, "wall")?)?;
            let at = opt_length_m(args, &["at", "at_m"], Some("at_cm"))?.ok_or("upsert_legacy_panel requires 'at'")?;
            let width = opt_length_m(args, &["width", "width_m"], Some("width_cm"))?.unwrap_or(PANEL_WIDTH_M);
            let coord = match args.get("wall_coord").or_else(|| args.get("coord")) {
                Some(Value::Null) | None => None,
                Some(v) => Some(parse_length_m_value(v)?),
            };
            let panel = Panel { wall, at, width, coord };
            let final_idx = match opt_usize(args, "panel_index").or_else(|| opt_usize(args, "index")) {
                Some(idx) if idx < state.layout.panels.len() => {
                    state.layout.panels[idx] = panel;
                    idx
                }
                Some(idx) => return Err(format!("panel index {idx} out of range")),
                None => {
                    state.layout.panels.push(panel);
                    state.layout.panels.len() - 1
                }
            };
            let warnings = sanitize_and_diff(&mut state.layout);
            Ok(json!({
                "panel_index": final_idx,
                "panel": state.layout.panels.get(final_idx),
                "panel_count": state.layout.panels.len(),
                "clamp_warnings": warnings
            }))
        }
        "remove_legacy_panel" => {
            let idx = opt_usize(args, "panel_index")
                .or_else(|| opt_usize(args, "index"))
                .ok_or("remove_legacy_panel requires integer 'panel_index' (or 'index')")?;
            if idx >= state.layout.panels.len() {
                return Err(format!("panel index {idx} out of range"));
            }
            state.layout.panels.remove(idx);
            Ok(json!({
                "panel_count": state.layout.panels.len(),
                "clamp_warnings": sanitize_and_diff(&mut state.layout)
            }))
        }
        other => Err(format!("unknown room_panel_types action '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ServerConfig;

    #[test]
    fn legacy_panel_aliases_and_update_rollback() {
        use sph_core::room::{CutoutCorner, Footprint, RoomDims};

        let mut s = ServerState::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        s.layout.room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 1.5,
            cut_length: 2.0,
        });
        let added = room_panel_types(
            &mut s,
            &json!({ "action": "upsert_legacy_panel", "wall": "right", "at": "5.0m", "wall_coord": "3.5m" }),
        )
        .unwrap();
        assert_eq!(added["panel_index"], 0);
        assert!((s.layout.panels[0].coord.unwrap() - 3.5).abs() < 1e-6);

        let upd = room_panel_types(
            &mut s,
            &json!({ "action": "upsert_legacy_panel", "panel_index": 0, "wall": "right", "at": "4.8m", "coord": "3.5m" }),
        )
        .unwrap();
        assert_eq!(upd["panel_index"], 0);
        assert!((s.layout.panels[0].coord.unwrap() - 3.5).abs() < 1e-6);
        assert!(room_panel_types(
            &mut s,
            &json!({ "action": "upsert_legacy_panel", "panel_index": 0, "wall": "left", "at": "1.5m", "wall_coord": "bad" }),
        )
        .is_err());

        room_panel_types(&mut s, &json!({ "action": "remove_legacy_panel", "panel_index": 0 })).unwrap();
        assert!(s.layout.panels.is_empty());

        let pt_id = room_panel_types(&mut s, &json!({ "action": "add", "name": "Mine" })).unwrap()["added_id"]
            .as_u64()
            .unwrap() as u32;
        let before = s.layout.clone();
        assert!(room_panel_types(
            &mut s,
            &json!({ "action": "update", "id": pt_id, "name": "Renamed", "points": [[99999.0, 0.5]] })
        )
        .is_err());
        assert_eq!(s.layout, before);
    }

    #[test]
    fn the_basic_diffuser_is_added_once() {
        let mut s = ServerState::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        let first = room_panel_types(&mut s, &json!({ "action": "add_basic_diffuser" })).unwrap();
        assert_eq!(room_panel_types(&mut s, &json!({ "action": "add_basic_diffuser" })).unwrap(), first);
        assert_eq!(first["panel_types"][0]["id"], first["added_id"]);
        assert_eq!(s.layout.panel_types.len(), 1);
    }

    #[test]
    fn octave_scattering_is_set_listed_and_checked() {
        let mut s = ServerState::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        let values = json!([0.15, null, 0.4, 0.75, 0.8, 0.7]);
        let added =
            room_panel_types(&mut s, &json!({ "action": "add", "name": "Diffuser", "octave_scattering": values }))
                .unwrap();
        let id = added["added_id"].clone();
        assert_eq!(added["panel_types"][0]["octave_scattering"], values);
        let before = s.layout.clone();
        for bad in [json!([0.1, 0.2]), json!([0.1, 0.2, 0.3, 0.4, 0.5, 1.6]), json!(["a", 0.2, 0.3, 0.4, 0.5, 0.6])] {
            let args = json!({ "action": "update", "id": id, "octave_scattering": bad });
            assert!(room_panel_types(&mut s, &args).is_err(), "{bad}");
            assert_eq!(s.layout, before);
        }
        // Something other than a list is refused and not passed over; null is no value at all.
        for bad in [json!(0.5), json!("0.5"), json!({ "500": 0.5 })] {
            let args = json!({ "action": "update", "id": id, "octave_scattering": bad });
            assert_eq!(room_panel_types(&mut s, &args).unwrap_err(), "'octave_scattering' must be a list");
        }
        let args = json!({ "action": "update", "id": id, "octave_scattering": null });
        assert!(room_panel_types(&mut s, &args).is_ok());
        assert_eq!(s.layout, before);
        let args = json!({ "action": "update", "id": id, "octave_scattering": [0.1, 0.2, 0.3, 0.4, 0.5, 1.6] });
        let error = room_panel_types(&mut s, &args).unwrap_err();
        assert!(error.starts_with("scattering 1.6 out of range"), "{error}");
    }

    #[test]
    fn adding_the_basic_diffuser_can_be_undone() {
        let mut s = ServerState::new(ServerConfig { demo_only: true, ..Default::default() }).unwrap();
        // Keeps to itself: no room from, and no message to, an app that is running.
        let args = json!({ "action": "add_basic_diffuser", "sync_desktop": false, "live_reload": false });
        for _ in 0..2 {
            crate::tools::call_tool(&mut s, "room_panel_types", &args).unwrap();
            assert_eq!((s.layout.panel_types.len(), s.layout_undo.len()), (1, 1));
        }
    }
}
