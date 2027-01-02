//! Exact JSON schema documentation for the `sweepspot://schemas/room` MCP resource.

use serde_json::{json, Value};
use sph_core::panel_type::{PANEL_TYPE_HZ, PANEL_TYPE_OCTAVE_POINTS};

fn footprint_schema() -> Value {
    json!({
        "serde_tag": "kind",
        "variants": {
            "Rectangle": {
                "fields": {},
                "example": { "kind": "Rectangle" }
            },
            "LShape": {
                "fields": { "corner": "FrontLeft|FrontRight|BackLeft|BackRight", "cut_width": "m", "cut_length": "m" },
                "example": { "kind": "LShape", "corner": "BackRight", "cut_width": 1.6, "cut_length": 2.0 }
            },
            "UShape": {
                "fields": { "side": "Front|Back|Left|Right", "notch_width": "m", "notch_depth": "m", "notch_offset": "m (default 0)" },
                "example": { "kind": "UShape", "side": "Right", "notch_width": 1.4, "notch_depth": 0.9, "notch_offset": 0.0 }
            },
            "Polygon": {
                "fields": { "verts": "[[x, y], ...] (3..=24 finite vertices, CW in screen coords, min edge 0.08 m, min area 1.5 m^2)" },
                "example": { "kind": "Polygon", "verts": [[0.0, 0.0], [4.5, 0.0], [4.5, 4.5], [3.0, 6.0], [0.0, 6.0]] }
            }
        }
    })
}

fn ceiling_schema() -> Value {
    json!({
        "serde_tag": "kind",
        "variants": {
            "Flat": {
                "fields": {},
                "example": { "kind": "Flat" }
            },
            "Slanted": {
                "fields": { "high_wall": "Front|Back|Left|Right", "high_height": "m (>= room.height)" },
                "example": { "kind": "Slanted", "high_wall": "Back", "high_height": 3.4 }
            },
            "Gable": {
                "fields": { "ridge": "FrontToBack|LeftToRight", "peak_height": "m (>= room.height)" },
                "example": { "kind": "Gable", "ridge": "FrontToBack", "peak_height": 3.8 }
            },
            "DoubleGable": {
                "fields": { "flat_height": "m", "slope_run": "m (horizontal run inward from each wall)" },
                "example": { "kind": "DoubleGable", "flat_height": 3.2, "slope_run": 1.1 }
            }
        }
    })
}

fn bay_and_openings_schema() -> Value {
    json!({
        "Bay": {
            "fields": {
                "wall": "Front|Back|Left|Right",
                "offset": "m from wall midpoint (default 0)",
                "opening": "m (0.6..=wall_len-0.2)",
                "front": "m (0.2..=opening; equal to opening for box bay)",
                "depth": "m (0.15..=3.0)",
                "head_gap": "m below ceiling (0.0..=1.5, default 0.30)",
                "glass": "WindowSpec"
            },
            "example": {
                "wall": "Front",
                "offset": 0.0,
                "opening": 2.4,
                "front": 1.4,
                "depth": 0.6,
                "head_gap": 0.3,
                "glass": { "double": true, "drapes": "Light", "drapes_closed": false, "sill": 0.45 }
            }
        },
        "WallNotch": {
            "fields": { "width": "m", "depth": "m", "offset": "m (default 0)" },
            "example": { "width": 1.2, "depth": 0.6, "offset": -0.3 }
        },
        "WindowSpec": {
            "fields": { "double": "bool", "drapes": "Drapes", "drapes_closed": "bool", "sill": "m (0.0..=2.0, default 0.9)" },
            "example": { "double": true, "drapes": "Heavy", "drapes_closed": true, "sill": 0.85 }
        },
        "Drapes": {
            "enum": ["None", "Light", "Heavy"],
            "example": "Heavy"
        },
        "CoupledSpace": {
            "enum": ["FreeSpace", "SmallHall", "AdjacentRoom", "Stairwell", "OpenPlan"],
            "example": "AdjacentRoom"
        }
    })
}

fn speaker_and_object_schema() -> Value {
    json!({
        "PlannedSpeaker": {
            "fields": {
                "role": "Left|Right|Center|Sub|SurroundLeft|SurroundRight|RearLeft|RearRight|Other",
                "pos": "{ x, y, z } m (mains: front baffle tweeter; sub: cabinet center)",
                "pinned": "bool (default false)",
                "cabinet_m": "m depth (0 = default; sub width & depth)",
                "kind": "StandMount|Tower",
                "woofer_z": "m (tower woofer height; 0 = default)",
                "sub_tune": "{ delay_ms (-15..=15), invert, phase_deg (0..=360), gain_db (-12..=12) }",
                "disabled": "bool (default false)",
                "toe_deg": "f64|null (-30..=60 deg; null = auto)",
                "tilt_deg": "f64|null (StandMount -20..=20, Tower -10..=10 deg; null = auto)",
                "sub_facing": "Left|Right|Front|Back|null (null = auto)",
                "stand_disabled": "bool (StandMount only)",
                "stand_height_m": "f64|null (0.02..=2.00 m)",
                "cabinet_w_m": "f64|null (0.05..=1.50 m)",
                "cabinet_h_m": "f64|null (0.08..=2.50 m)",
                "axis_x_m": "f64|null",
                "axis_y_m": "f64|null",
                "name_id": "u32 (index into Layout.names; 0 = unnamed)"
            },
            "example": {
                "role": "Left",
                "pos": { "x": 1.1, "y": 0.85, "z": 1.0 },
                "pinned": false,
                "cabinet_m": 0.28,
                "kind": "StandMount",
                "woofer_z": 0.0,
                "sub_tune": { "delay_ms": 0.0, "invert": false, "phase_deg": 0.0, "gain_db": 0.0 },
                "disabled": false,
                "toe_deg": 18.0,
                "tilt_deg": -2.0,
                "sub_facing": null,
                "stand_disabled": false,
                "stand_height_m": 0.65
            }
        },
        "RoomObject": {
            "object_kinds": [
                "Bed", "Desk", "Cabinet", "Door", "Rug", "Sofa", "Soffit",
                "Panel5", "Panel10", "Panel15", "Window", "TvConsole", "Tv",
                "Opening", "DiningTable", "Chair", "Bookshelf", "Wall"
            ],
            "mount_enum": ["Wall", "Ceiling", "CeilingCorner"],
            "fields": {
                "kind": "ObjectKind",
                "x": "m (left edge)",
                "y": "m (front edge)",
                "w": "m (along x)",
                "d": "m (along y)",
                "h": "m (height; 0 = kind default; range 0.1..=2.6)",
                "bottom": "f64|null (m above floor for panels/vertical soffits)",
                "air_gap": "f64|null (0.0..=0.30 m behind panel)",
                "mount": "Wall|Ceiling|CeilingCorner (default Wall)",
                "thickness": "f64|null (ceiling panel 0.02..=0.30 m)",
                "panel_type": "u32|null (PanelType.id)",
                "disabled": "bool",
                "pinned": "bool",
                "open": "bool (doors)",
                "side_wall": "bool (corner door orientation)",
                "double_door": "bool",
                "hinge_flip": "bool",
                "window": "WindowSpec",
                "facing": "u8 (0..=3, 90 deg CW steps)",
                "mount_z": "f64|null (bottom elevation for TV)",
                "name_id": "u32",
                "coupled": "CoupledSpace",
                "angle_deg": "f64 (CW plan rotation in degrees, default 0)"
            },
            "example": {
                "kind": "Panel10",
                "x": 0.0,
                "y": 1.9,
                "w": 0.10,
                "d": 0.60,
                "h": 1.20,
                "bottom": 0.60,
                "air_gap": 0.05,
                "mount": "Wall",
                "panel_type": 1,
                "disabled": false,
                "pinned": true,
                "open": false,
                "side_wall": false,
                "double_door": false,
                "hinge_flip": false,
                "window": { "double": false, "drapes": "None", "drapes_closed": false, "sill": 0.9 },
                "facing": 3,
                "coupled": "FreeSpace",
                "angle_deg": 0.0
            }
        }
    })
}

fn acoustics_and_rules_schema() -> Value {
    let required_hz: Vec<f64> = PANEL_TYPE_OCTAVE_POINTS.iter().map(|&i| PANEL_TYPE_HZ[i]).collect();
    json!({
        "PanelType": {
            "freqs_hz": PANEL_TYPE_HZ,
            "required_octave_centers_hz": required_hz,
            "alpha_range": [0.0, 1.5],
            "scattering_range": [0.0, 1.5],
            "reserved_names": ["Built-in", "+ Basic diffuser"],
            "note": "Serialized as { id (1..=i32::MAX), name, points: [[hz, alpha], ...], scattering?: [[octave_hz, coefficient], ...] }. Reserved names are matched case-insensitively.",
            "example": {
                "id": 1,
                "name": "Mineral wool 100mm",
                "points": [
                    [125.0, 0.35],
                    [250.0, 0.72],
                    [500.0, 0.95],
                    [1000.0, 0.99],
                    [2000.0, 0.98],
                    [4000.0, 0.92]
                ]
            }
        },
        "FloorCovering": {
            "enum": ["Hard", "ThinCarpet", "Carpet", "CarpetOnUnderlay"],
            "example": "CarpetOnUnderlay"
        },
        "WallConstruction": {
            "enum": ["Standard", "Concrete", "Drywall", "OpenTimber"],
            "example": "Drywall"
        },
        "SeatStyle": {
            "enum": ["Seat", "Head"],
            "example": "Seat"
        },
        "SpacingRules": {
            "fields": {
                "side_share": "f64 (default 0.20)",
                "side_most": "m (default 0.6096)",
                "least_ratio": "f64 (default 0.83)",
                "most_ratio": "f64 (default 1.0)",
                "most_apart": "m (default 4.0)",
                "fill": "f64 (default 0.90)",
                "room": "{ front_share, uneven, walkway, off_sofa, off_wall } | null"
            },
            "example": {
                "side_share": 0.20,
                "side_most": 0.6096,
                "least_ratio": 0.83,
                "most_ratio": 1.0,
                "most_apart": 4.0,
                "fill": 0.90,
                "room": { "front_share": 0.3333, "uneven": 0.3048, "walkway": 0.9144, "off_sofa": 0.4572, "off_wall": 0.6096 }
            }
        }
    })
}

fn minimal_layout_example() -> Value {
    json!({
        "room": {
            "width": 4.5,
            "length": 6.0,
            "height": 2.6,
            "ceiling": { "kind": "Flat" },
            "footprint": { "kind": "Rectangle" }
        },
        "seat": { "x": 2.25, "y": 3.72, "z": 1.1 },
        "seat_style": "Seat",
        "speakers": [
            { "role": "Left", "pos": { "x": 1.125, "y": 0.8, "z": 1.0 } },
            { "role": "Right", "pos": { "x": 3.375, "y": 0.8, "z": 1.0 } },
            { "role": "Sub", "pos": { "x": 1.75, "y": 0.35, "z": 0.3 } }
        ],
        "area": 1,
        "crossover_hz": 80.0,
        "eq": "None",
        "rt60_s": 0.4,
        "floor_covering": "Hard",
        "wall_construction": "Standard",
        "objects": [],
        "panels": []
    })
}

/// Comprehensive, exact JSON schema reference served at `sweepspot://schemas/room`.
pub fn room_schemas_document() -> Value {
    json!({
        "schema": "sweepspot://schemas/room",
        "coordinates": {
            "x": "left-to-right from left wall, meters (left as seen from seat facing front wall)",
            "y": "front-to-back from front wall (behind main speakers), meters",
            "z": "floor-to-ceiling above floor, meters",
            "unit_strings": "MCP tool length arguments also accept strings like '236cm', '2.3 meters', '7 ft 9 in'."
        },
        "types": {
            "Footprint": footprint_schema(),
            "Ceiling": ceiling_schema(),
            "openings": bay_and_openings_schema(),
            "placement": speaker_and_object_schema(),
            "acoustics": acoustics_and_rules_schema(),
            "Layout": {
                "note": "All optional fields default on deserialize; eq enum is None|CutOnly|Full.",
                "example": minimal_layout_example()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::coupled_space::CoupledSpace;
    use sph_core::floor_covering::FloorCovering;
    use sph_core::panel_type::PanelType;
    use sph_core::planner::{
        Drapes, Layout, Mount, ObjectKind, PlannedSpeaker, RoomObject, SeatStyle, SpacingRules, WallConstruction,
        WindowSpec,
    };
    use sph_core::room::{Bay, Ceiling, Footprint, WallNotch};

    #[test]
    fn all_schema_examples_deserialize_into_sph_core_types() {
        let doc = room_schemas_document();
        let types = &doc["types"];

        for (name, v) in types["Footprint"]["variants"].as_object().unwrap() {
            let parsed: Footprint = serde_json::from_value(v["example"].clone())
                .unwrap_or_else(|e| panic!("Footprint::{name} failed: {e}"));
            let _ = parsed;
        }
        for (name, v) in types["Ceiling"]["variants"].as_object().unwrap() {
            let parsed: Ceiling =
                serde_json::from_value(v["example"].clone()).unwrap_or_else(|e| panic!("Ceiling::{name} failed: {e}"));
            let _ = parsed;
        }

        let op = &types["openings"];
        let _: Bay = serde_json::from_value(op["Bay"]["example"].clone()).unwrap();
        let _: WallNotch = serde_json::from_value(op["WallNotch"]["example"].clone()).unwrap();
        let _: WindowSpec = serde_json::from_value(op["WindowSpec"]["example"].clone()).unwrap();
        let _: Drapes = serde_json::from_value(op["Drapes"]["example"].clone()).unwrap();
        let _: CoupledSpace = serde_json::from_value(op["CoupledSpace"]["example"].clone()).unwrap();

        let pl = &types["placement"];
        let _: PlannedSpeaker = serde_json::from_value(pl["PlannedSpeaker"]["example"].clone()).unwrap();
        let _: RoomObject = serde_json::from_value(pl["RoomObject"]["example"].clone()).unwrap();
        let kinds: Vec<ObjectKind> = serde_json::from_value(pl["RoomObject"]["object_kinds"].clone()).unwrap();
        assert_eq!(kinds.len(), ObjectKind::ALL.len());
        let mounts: Vec<Mount> = serde_json::from_value(pl["RoomObject"]["mount_enum"].clone()).unwrap();
        assert_eq!(mounts.len(), 3);

        let ac = &types["acoustics"];
        let pt: PanelType = serde_json::from_value(ac["PanelType"]["example"].clone()).unwrap();
        assert_eq!(pt.id, 1);
        assert!(PANEL_TYPE_OCTAVE_POINTS.iter().all(|&i| pt.alpha[i].is_some()));
        let _: FloorCovering = serde_json::from_value(ac["FloorCovering"]["example"].clone()).unwrap();
        let _: WallConstruction = serde_json::from_value(ac["WallConstruction"]["example"].clone()).unwrap();
        let _: SeatStyle = serde_json::from_value(ac["SeatStyle"]["example"].clone()).unwrap();
        let _: SpacingRules = serde_json::from_value(ac["SpacingRules"]["example"].clone()).unwrap();

        let layout: Layout = serde_json::from_value(types["Layout"]["example"].clone()).unwrap();
        assert_eq!(layout.speakers.len(), 3);
    }

    #[test]
    fn enum_lists_and_panel_freqs_match_core_constants() {
        let doc = room_schemas_document();
        let ac = &doc["types"]["acoustics"];
        let freqs: Vec<f64> = serde_json::from_value(ac["PanelType"]["freqs_hz"].clone()).unwrap();
        assert_eq!(freqs, PANEL_TYPE_HZ);

        let drapes: Vec<Drapes> = serde_json::from_value(doc["types"]["openings"]["Drapes"]["enum"].clone()).unwrap();
        assert_eq!(drapes.len(), 3);
        let coupled: Vec<CoupledSpace> =
            serde_json::from_value(doc["types"]["openings"]["CoupledSpace"]["enum"].clone()).unwrap();
        assert_eq!(coupled.len(), CoupledSpace::ALL.len());
        let floors: Vec<FloorCovering> = serde_json::from_value(ac["FloorCovering"]["enum"].clone()).unwrap();
        assert_eq!(floors.len(), FloorCovering::ALL.len());
        let walls: Vec<WallConstruction> = serde_json::from_value(ac["WallConstruction"]["enum"].clone()).unwrap();
        assert_eq!(walls.len(), WallConstruction::ALL.len());
        let seats: Vec<SeatStyle> = serde_json::from_value(ac["SeatStyle"]["enum"].clone()).unwrap();
        assert_eq!(seats.len(), 2);
    }
}
