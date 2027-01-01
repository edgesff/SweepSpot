//! Unit and end-to-end tests for the global debug snapshot system.

use super::cli::{parse_args, CliArgs};
use super::compare::{compare_curves, interp_log_freq};
use super::schema::{DebugSnapshot, SNAPSHOT_FORMAT, SNAPSHOT_SCHEMA_VERSION};
use super::{anonymize_snapshot, build_offline_snapshot, write_json, OfflineSnapshotConfig};
use crate::planner_view::SavedPlanner;
use crate::session::{self, PositionData, Provenance, SessionFile, TakeData, TakeKind};
use crate::settings::Settings;
use sph_audio::DEMO_ID;
use sph_core::analysis::{analyze, AnalysisSettings};
use sph_core::calibration::Calibration;
use sph_core::channels::Role;
use sph_core::plan::{MeasurementPlan, PlanSettings};
use sph_core::planner::LayoutPreset;
use sph_core::score::EqPlan;
use sph_core::sim::{simulate_recording, SimRoom};
use sph_core::stereo_sub::StereoSubKind;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("sweepspot-debug-test-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn interp_log_freq_handles_endpoints_and_log_midpoints() {
    let grid = [20.0, 40.0, 80.0, 160.0];
    let vals = [0.0, 10.0, 20.0, 30.0];
    assert!((interp_log_freq(&grid, &vals, 20.0).unwrap() - 0.0).abs() < 1e-9);
    assert!((interp_log_freq(&grid, &vals, 160.0).unwrap() - 30.0).abs() < 1e-9);
    // Geometric midpoint of 40 and 80 Hz is 40*sqrt(2) ≈ 56.5685 Hz -> halfway in dB = 15.0.
    let mid = (40.0_f64 * 80.0_f64).sqrt();
    assert!((interp_log_freq(&grid, &vals, mid).unwrap() - 15.0).abs() < 1e-6);
    assert!(interp_log_freq(&grid, &vals, 10.0).is_none());
    assert!(interp_log_freq(&grid, &vals, 500.0).is_none());
}

#[test]
fn compare_curves_recovers_exact_offset_and_residuals() {
    // 48 log-spaced points from 20 to 250 Hz.
    let n = 48usize;
    let sim: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let u = i as f64 / (n - 1) as f64;
            let f = 20.0 * (250.0 / 20.0_f64).powf(u);
            let y = 4.0 * (f.ln() * 3.0).sin() - 2.0 * (f.ln() * 5.0).cos();
            (f, y)
        })
        .collect();
    let meas_grid: Vec<f64> = sim.iter().map(|&(f, _)| f).collect();
    let offset_added = 78.5;
    let meas_exact: Vec<f64> = sim.iter().map(|&(_, y)| y + offset_added).collect();

    let cmp = compare_curves("Identical", &sim, None, &meas_grid, &meas_exact, (40.0, 160.0)).unwrap();
    assert!((cmp.level_offset_db.unwrap() - (-offset_added)).abs() < 1e-6);
    assert!(cmp.rms_error_db.unwrap() < 1e-6);
    assert!(cmp.mae_db.unwrap() < 1e-6);
    assert!((cmp.pearson_r.unwrap() - 1.0).abs() < 1e-6);
    assert_eq!(cmp.band_errors.len(), 3);

    // Inject a known +6 dB underprediction near 63 Hz and -8 dB overprediction near 125 Hz.
    let mut meas_perturbed = meas_exact.clone();
    let idx_63 =
        meas_grid.iter().enumerate().min_by(|a, b| (a.1 - 63.0).abs().total_cmp(&(b.1 - 63.0).abs())).unwrap().0;
    let idx_125 =
        meas_grid.iter().enumerate().min_by(|a, b| (a.1 - 125.0).abs().total_cmp(&(b.1 - 125.0).abs())).unwrap().0;
    meas_perturbed[idx_63] += 6.0;
    meas_perturbed[idx_125] -= 8.0;

    let cmp2 = compare_curves("Perturbed", &sim, None, &meas_grid, &meas_perturbed, (40.0, 160.0)).unwrap();
    let under = cmp2.max_underpredict.expect("expected underpredict peak");
    let over = cmp2.max_overpredict.expect("expected overpredict peak");
    assert!((under.freq_hz - meas_grid[idx_63]).abs() < 1e-6);
    assert!(under.delta_db > 5.0);
    assert!((over.freq_hz - meas_grid[idx_125]).abs() < 1e-6);
    assert!(over.delta_db < -7.0);
    assert!(cmp2.rms_error_db.unwrap() > 1.0);
}

#[test]
fn cli_arg_parser_handles_flags_and_errors() {
    assert_eq!(parse_args(["--demo"]).unwrap(), None);

    let parsed = parse_args([
        "--debug-snapshot",
        "-o",
        "out.json",
        "--data-dir",
        "/tmp/data",
        "--planner=room.sphroom",
        "--session",
        "meas.sphs",
        "--settings=set.json",
        "--position",
        "Position 1",
        "--no-acoustics",
        "--run-eq",
        "--include-irs",
        "--compact",
    ])
    .unwrap()
    .unwrap();
    assert_eq!(
        parsed,
        CliArgs {
            out_path: Some(PathBuf::from("out.json")),
            stdout: false,
            data_dir: Some(PathBuf::from("/tmp/data")),
            settings_path: Some(PathBuf::from("set.json")),
            planner_path: Some(PathBuf::from("room.sphroom")),
            session_path: Some(PathBuf::from("meas.sphs")),
            position: Some("Position 1".to_string()),
            run_acoustics: false,
            run_eq: true,
            include_raw_irs: true,
            anonymize: true,
            pretty: false,
            show_help: false,
        }
    );

    let raw_args = parse_args(["--debug-snapshot", "--no-anonymize"]).unwrap().unwrap();
    assert!(!raw_args.anonymize);
    let reenabled = parse_args(["--debug-snapshot", "--no-anonymize", "--anonymize"]).unwrap().unwrap();
    assert!(reenabled.anonymize);

    let stdout_args = parse_args(["--export-debug", "--out=-"]).unwrap().unwrap();
    assert!(stdout_args.stdout);
    assert!(stdout_args.out_path.is_none());
    assert!(stdout_args.anonymize);

    assert!(parse_args(["--debug-snapshot", "--unknown-flag"]).is_err());
    assert!(parse_args(["--debug-snapshot", "--out"]).is_err());
}

#[test]
fn offline_snapshot_end_to_end_populates_all_sections_and_round_trips_json() {
    let dir = unique_temp_dir("e2e");

    // 1. Write settings.json with distinct EQ plan to verify mismatch detection too.
    let settings = Settings { bass_shelf_db: 4, eq_plan: EqPlan::Full.index(), ..Settings::default() };
    let settings_path = dir.join("settings.json");
    std::fs::write(&settings_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    // 2. Write planner.json with a Stereo layout (EQ plan = CutOnly -> triggers config mismatch).
    let mut saved = SavedPlanner::default();
    saved.layout = sph_core::planner::Layout::preset(saved.layout.room, LayoutPreset::Stereo);
    saved.eq_index = EqPlan::CutOnly.index();
    saved.layout.eq = EqPlan::CutOnly;
    let planner_path = dir.join("planner.json");
    std::fs::write(&planner_path, serde_json::to_string_pretty(&saved).unwrap()).unwrap();

    // 3. Generate a real simulated stereo measurement and write autosave.sphs.
    let room = SimRoom::typical(2, 42);
    let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
    let meas =
        analyze(&simulate_recording(&plan.program(), &room), room.input_rate, &plan, &AnalysisSettings::default())
            .unwrap();
    let take = TakeData {
        measurement: meas,
        kind: TakeKind::New,
        point: 0,
        channel_count: 2,
        roles: vec![Role::Left, Role::Right],
        moved: None,
        ref_distance_m: Some(2.4),
        geometry: None,
        stereo_sub: StereoSubKind::None,
        stereo_sub_crossover_hz: None,
        provenance: Provenance::default(),
    };
    let pos_data = PositionData {
        name: "Living room A".to_string(),
        note: "Baseline placement".to_string(),
        speaker_notes: BTreeMap::new(),
        hidden: false,
        sub_align_manual: false,
        manual_subs: BTreeMap::new(),
        takes: vec![take],
        ..Default::default()
    };
    let session_file = SessionFile::new(vec![pos_data], 2, None, None);
    let session_path = dir.join(format!("autosave.{}", session::EXTENSION));
    session::save(&session_path, &session_file).unwrap();

    // 4. Build offline snapshot with acoustics + EQ enabled (anonymized by default).
    let cfg = OfflineSnapshotConfig {
        data_dir: Some(dir.clone()),
        settings_path: None,
        planner_path: None,
        session_path: None,
        position_selector: Some("Living room A".to_string()),
        run_acoustics: true,
        run_eq: true,
        include_raw_irs: false,
        anonymize: true,
    };
    let snap = build_offline_snapshot(&cfg).expect("build offline snapshot");

    assert_eq!(snap.format, SNAPSHOT_FORMAT);
    assert_eq!(snap.schema_version, SNAPSHOT_SCHEMA_VERSION);
    assert_eq!(snap.source, "cli");
    assert!(!snap.include_raw_irs);
    assert!(snap.anonymized);
    assert_eq!(snap.exported_unix, 0);
    assert!(snap.data_folder.is_none());
    assert!(snap.raw_session.is_none());

    // Planner section + 3D acoustics.
    assert!(!snap.planner.analysis.plots.grid_hz.is_empty());
    assert_eq!(snap.planner.analysis.plots.grid_hz.len(), snap.planner.analysis.plots.system_curve_db.len());
    assert!(!snap.planner.analysis.modes.is_empty());
    let ac = snap.planner.acoustics.as_ref().expect("3D acoustics should be simulated");
    assert_eq!(ac.bands_hz.len(), 6);
    assert!(!ac.echogram_1ms_db.is_empty());

    // Measure section (anonymized position name & note).
    assert_eq!(snap.measure.position_count, 1);
    let mpos = &snap.measure.positions[0];
    assert_eq!(mpos.name, "Position 1");
    assert!(mpos.note.is_empty());
    assert!(mpos.eval.as_ref().and_then(|e| e.system.as_ref()).is_some());
    assert_eq!(mpos.main_report.speakers.len(), 2);
    assert!(mpos.main_report.speakers[0].group_delay.is_some());

    // Bass Graphs section (both planner & measured).
    assert!(snap.bass_graphs.planner_breakdown.is_some());
    assert_eq!(
        snap.bass_graphs.measured_breakdown.as_ref().map(|b| b.source_label.as_str()),
        Some("Measured · Position 1")
    );

    // EQ Studio section.
    assert_eq!(snap.eq_studio.input_summary.as_ref().map(|i| i.source_name.as_str()), Some("Measured · Position 1"));
    let eq_res = snap.eq_studio.result.as_ref().expect("EQ result should be computed");
    assert!(!eq_res.grid_hz.is_empty());
    assert_eq!(eq_res.grid_hz.len(), eq_res.after_system_db.len());

    // Simulated vs Measured section.
    let cmp = snap.sim_vs_measured.as_ref().expect("sim_vs_measured should exist");
    assert_eq!(cmp.measured_position_name, "Position 1");
    let sys_cmp = cmp.system_bass.as_ref().expect("system_bass comparison");
    assert!(!sys_cmp.grid_hz.is_empty());
    assert_eq!(sys_cmp.grid_hz.len(), sys_cmp.residual_db.len());
    assert!(sys_cmp.rms_error_db.is_some());
    assert!(!cmp.per_speaker_bass.is_empty());
    assert_eq!(cmp.scalars.speaker_distances.len(), 2);
    assert!(
        cmp.config_mismatches.iter().any(|m| m.contains("EQ plan differs")),
        "expected EQ plan mismatch warning, got: {:?}",
        cmp.config_mismatches
    );

    // 5. Write JSON to disk and verify clean round-trip deserialization + zero leaked names/notes.
    let out_file = dir.join("debug.json");
    let bytes = write_json(&out_file, &snap, true).expect("write snapshot JSON");
    assert!(bytes > 10_000);
    let raw = std::fs::read_to_string(&out_file).unwrap();
    assert!(!raw.contains("Living room A"), "position name should be anonymized");
    assert!(!raw.contains("Baseline placement"), "position note should be stripped");
    let roundtrip: DebugSnapshot = serde_json::from_str(&raw).expect("round-trip deserialize");
    assert_eq!(roundtrip.measure.position_count, 1);
    assert!(roundtrip.anonymized);
    assert!(roundtrip.raw_session.is_none());

    // 6. Verify include_raw_irs embeds anonymized raw_session.
    let mut cfg_irs = cfg.clone();
    cfg_irs.run_acoustics = false;
    cfg_irs.run_eq = false;
    cfg_irs.include_raw_irs = true;
    let snap_irs = build_offline_snapshot(&cfg_irs).expect("build with IRs");
    let raw_sf = snap_irs.raw_session.as_ref().expect("raw_session should be present");
    assert_eq!(raw_sf.positions.len(), 1);
    assert_eq!(raw_sf.positions[0].name, "Position 1");
    assert!(raw_sf.positions[0].note.is_empty());
    assert_eq!(raw_sf.saved_unix, 0);

    // 7. Verify --no-anonymize opt-out retains raw metadata for local debugging.
    let mut cfg_raw = cfg;
    cfg_raw.run_acoustics = false;
    cfg_raw.run_eq = false;
    cfg_raw.anonymize = false;
    let snap_raw = build_offline_snapshot(&cfg_raw).expect("build unanonymized snapshot");
    assert!(!snap_raw.anonymized);
    assert_eq!(snap_raw.measure.positions[0].name, "Living room A");
    assert!(snap_raw.data_folder.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn anonymize_strips_all_personal_data_and_preserves_cross_references() {
    let dir = unique_temp_dir("anon-pii");

    // Create a realistic UMIK-1 calibration file with serial number & personal filename.
    let cal_text = "\"Sens Factor =-18.123dB, SERNO: 7199887\"\n10.0 -1.2\n100.0 0.1\n1000.0 0.0\n20000.0 -0.8\n";
    let cal_path = dir.join("Alice_7199887_90deg.txt");
    std::fs::write(&cal_path, cal_text).unwrap();
    let cal = Calibration::parse(cal_text, "Alice_7199887_90deg.txt").unwrap();
    let cal_fp = cal.fingerprint();
    let cal_summary = cal.summary();

    // Populate Settings with sensitive device IDs, historical devices, paths, and pasted text.
    let active_in_id = "{0.0.1.00000000}.{alice-mic-guid-1111}";
    let old_in_id = "{0.0.1.00000000}.{bob-headset-guid-2222}";
    let active_out_id = "{0.0.0.00000000}.{alice-avr-guid-3333}";
    let old_out_id = "Bob's AirPods Pro";

    let mut settings = Settings {
        input_id: Some(active_in_id.to_string()),
        output_id: Some(active_out_id.to_string()),
        calibration_path: Some(cal_path.clone()),
        temperature: "secret_pasted_password".to_string(),
        ref_distance: "alice@example.com".to_string(),
        ..Settings::default()
    };
    settings.spl_offsets.insert(active_in_id.to_string(), 118.5);
    settings.spl_offsets.insert(old_in_id.to_string(), 105.0);
    settings.spl_offsets.insert(DEMO_ID.to_string(), 100.0);
    settings.enabled_channels.insert(active_out_id.to_string(), vec![0, 1]);
    settings.enabled_channels.insert(old_out_id.to_string(), vec![0, 1]);
    settings.roles.insert(active_out_id.to_string(), BTreeMap::from([(0, Role::Left), (1, Role::Right)]));
    settings.roles.insert(old_out_id.to_string(), BTreeMap::from([(0, Role::Left)]));
    settings.reference.insert(active_out_id.to_string(), 0);
    settings.reference.insert(old_out_id.to_string(), 1);
    settings.stereo_sub.insert(active_out_id.to_string(), StereoSubKind::None);
    settings.stereo_sub.insert(old_out_id.to_string(), StereoSubKind::Combined);
    std::fs::write(dir.join("settings.json"), serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    // Write planner.json.
    let mut saved = SavedPlanner::default();
    saved.layout = sph_core::planner::Layout::preset(saved.layout.room, LayoutPreset::Stereo);
    std::fs::write(dir.join("planner.json"), serde_json::to_string_pretty(&saved).unwrap()).unwrap();

    // Build a session with personal names, notes, speaker notes, real timestamps, and device provenance.
    let room = SimRoom::typical(2, 7);
    let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
    let meas =
        analyze(&simulate_recording(&plan.program(), &room), room.input_rate, &plan, &AnalysisSettings::default())
            .unwrap();
    let prov = Provenance {
        unix_time: 1_750_123_456,
        app_version: "0.1.0".to_string(),
        input_id: active_in_id.to_string(),
        input_name: "Alice's UMIK-1 (SN 7199887)".to_string(),
        output_id: active_out_id.to_string(),
        output_name: "Alice's Living Room Denon AVR".to_string(),
        level_dbfs: -20.0,
        calibration: Some((cal_fp.clone(), cal_summary.clone())),
        temperature_c: Some(21.0),
    };
    let take0 = TakeData {
        measurement: meas.clone(),
        kind: TakeKind::New,
        point: 0,
        channel_count: 2,
        roles: vec![Role::Left, Role::Right],
        moved: None,
        ref_distance_m: Some(2.3),
        geometry: None,
        stereo_sub: StereoSubKind::None,
        stereo_sub_crossover_hz: None,
        provenance: prov.clone(),
    };
    let take1 = TakeData { point: 1, ..take0.clone() };
    let pos0 = PositionData {
        name: "Alice's Bedroom - 123 Main St".to_string(),
        note: "Near Sarah's desk, call 555-0199".to_string(),
        speaker_notes: BTreeMap::from([(0, "Left KEF by John's window".to_string())]),
        hidden: false,
        sub_align_manual: false,
        manual_subs: BTreeMap::new(),
        takes: vec![take0, take1],
        ..Default::default()
    };
    let pos1 = PositionData {
        name: "Smith Basement Studio".to_string(),
        note: "Private home note".to_string(),
        speaker_notes: BTreeMap::new(),
        hidden: false,
        sub_align_manual: false,
        manual_subs: BTreeMap::new(),
        takes: vec![TakeData {
            measurement: meas,
            kind: TakeKind::New,
            point: 0,
            channel_count: 2,
            roles: vec![Role::Left, Role::Right],
            moved: None,
            ref_distance_m: Some(2.3),
            geometry: None,
            stereo_sub: StereoSubKind::None,
            stereo_sub_crossover_hz: None,
            provenance: Provenance {
                unix_time: 1_750_123_999,
                input_id: DEMO_ID.to_string(),
                input_name: "Demo microphone (simulated room)".to_string(),
                output_id: old_out_id.to_string(),
                output_name: "Bob's AirPods Pro".to_string(),
                ..prov
            },
        }],
        ..Default::default()
    };
    let mut session_file = SessionFile::new(vec![pos0, pos1], 9, Some(cal), None);
    session_file.saved_unix = 1_750_124_000;
    let session_path = dir.join("SmithHomeTheater.sphs");
    session::save(&session_path, &session_file).unwrap();

    // Build unanonymized first so we can also simulate live GUI fields (input/output names, pending note, compare).
    let cfg = OfflineSnapshotConfig {
        data_dir: Some(dir.clone()),
        settings_path: None,
        planner_path: None,
        session_path: Some(session_path.clone()),
        position_selector: Some("Alice's Bedroom".to_string()),
        run_acoustics: false,
        run_eq: false,
        include_raw_irs: true,
        anonymize: false,
    };
    let mut snap = build_offline_snapshot(&cfg).expect("build raw snapshot");
    snap.app.audio_setup.input_name = Some("Alice's UMIK-1 (SN 7199887)".to_string());
    snap.app.audio_setup.output_name = Some("Alice's Living Room Denon AVR".to_string());
    snap.app.ui_state.pending_note = "Secret draft note from Alice".to_string();
    snap.app.ui_state.compare_position = Some(1);
    snap.app.ui_state.compare_position_name = Some("Smith Basement Studio".to_string());
    // H6 canaries: Room Planner custom names, panel type names, and calibration provenance/timestamp.
    snap.planner.saved_state.layout.seat_name = "Alice's Recliner".to_string();
    snap.planner.saved_state.layout.set_speaker_name(0, "Alice's Left Tower");
    snap.planner.saved_state.layout.panel_types.push(sph_core::panel_type::PanelType {
        id: 7,
        name: "Smith Custom Absorber".to_string(),
        alpha: [Some(0.6); 21],
        scattering: [None; 6],
    });
    snap.planner.saved_state.layout.calibration = Some(sph_core::planner::RoomCalibration {
        source_position: "Alice's Bedroom".to_string(),
        captured_unix: 1_750_124_111,
        ..sph_core::planner::RoomCalibration::default()
    });
    if let Some(tip) = snap.planner.analysis.tips.first_mut() {
        tip.text.push_str(" (Alice's Left Tower / Smith Custom Absorber)");
    }
    if let Some(comp) = snap.planner.analysis.plots.components.first_mut() {
        comp.label = "Alice's Left Tower".to_string();
        comp.short_label = "Alice's Lef…".to_string();
    }

    anonymize_snapshot(&mut snap);

    let json = serde_json::to_string_pretty(&snap).expect("serialize anonymized snapshot");
    // Strip binary base64 IR payloads only for substring scanning (random base64 can contain 3-letter
    // words like "bob" by chance), while keeping every single metadata/provenance/calibration field.
    let mut scan_snap = snap.clone();
    if let Some(sf) = scan_snap.raw_session.as_mut() {
        for p in &mut sf.positions {
            for t in &mut p.takes {
                for s in &mut t.measurement.speakers {
                    s.ir.clear();
                }
                if let Some(r) = t.measurement.reference_last.as_mut() {
                    r.ir.clear();
                }
            }
        }
    }
    let scan_json = serde_json::to_string_pretty(&scan_snap).expect("serialize scan snapshot");
    let json_lower = scan_json.to_lowercase();

    // Verify ZERO PII canary strings survive anywhere in the entire serialized JSON.
    let forbidden = [
        "alice",
        "bob",
        "sarah",
        "john",
        "smith",
        "7199887",
        "123 main st",
        "555-0199",
        "airpods",
        "denon",
        "secret_pasted_password",
        "example.com",
        "sweepspot-debug-test",
        "smithhometheater",
        "alice-mic-guid",
        "bob-headset-guid",
        "alice-avr-guid",
        "1750123456",
        "1750123999",
        "1750124000",
        "1750124111",
        "recliner",
        "custom absorber",
        &cal_fp.to_lowercase(),
    ];
    for needle in forbidden {
        if let Some(pos) = json_lower.find(needle) {
            let lo = pos.saturating_sub(40);
            let hi = (pos + needle.len() + 40).min(scan_json.len());
            panic!("anonymized JSON leaked sensitive token '{needle}' near: {:?}", &scan_json[lo..hi]);
        }
    }
    // Sanity check that the full snapshot JSON (with IRs intact) is valid and round-trips cleanly.
    let _rt: DebugSnapshot = serde_json::from_str(&json).expect("anonymized snapshot round-trip");

    // Verify referential integrity & preserved acoustic metadata.
    assert!(snap.anonymized);
    assert_eq!(snap.exported_unix, 0);
    assert!(snap.data_folder.is_none());
    assert!(snap.app.settings.calibration_path.is_none());
    assert!(snap.app.audio_setup.calibration_path.is_none());
    assert!(snap.app.audio_setup.session_path.is_none());
    assert_eq!(snap.app.settings.temperature, "");
    assert_eq!(snap.app.settings.ref_distance, "");

    assert_eq!(snap.app.audio_setup.input_id.as_deref(), Some("input-1"));
    assert_eq!(snap.app.audio_setup.input_name.as_deref(), Some("Input device 1"));
    assert_eq!(snap.app.audio_setup.output_id.as_deref(), Some("output-1"));
    assert_eq!(snap.app.audio_setup.output_name.as_deref(), Some("Output device 1"));
    assert_eq!(snap.app.settings.input_id.as_deref(), Some("input-1"));
    assert_eq!(snap.app.settings.output_id.as_deref(), Some("output-1"));
    assert_eq!(snap.app.settings.spl_offsets.get("input-1"), Some(&118.5));
    assert_eq!(snap.app.settings.spl_offsets.get(DEMO_ID), Some(&100.0));
    assert!(snap.app.settings.roles.contains_key("output-1"));
    assert_eq!(snap.app.settings.roles.len(), 2);

    assert_eq!(snap.app.audio_setup.calibration_fingerprint.as_deref(), Some("cal-1"));
    let cal_sum = snap.app.audio_setup.calibration_summary.as_deref().unwrap();
    assert!(cal_sum.starts_with("Calibration 1 · 4 pts, 10 Hz"), "got: {cal_sum}");

    assert_eq!(snap.app.ui_state.selected_position_name.as_deref(), Some("Position 1"));
    assert_eq!(snap.app.ui_state.compare_position_name.as_deref(), Some("Position 2"));
    assert!(snap.app.ui_state.pending_note.is_empty());

    assert_eq!(snap.measure.positions[0].name, "Position 1");
    assert!(snap.measure.positions[0].note.is_empty());
    assert!(snap.measure.positions[0].speaker_notes.is_empty());
    assert_eq!(snap.measure.positions[0].takes[0].provenance.input_id, "input-1");
    assert_eq!(snap.measure.positions[0].takes[0].provenance.input_name, "Input device 1");
    assert_eq!(snap.measure.positions[0].takes[0].provenance.output_id, "output-1");
    assert_eq!(snap.measure.positions[0].takes[0].provenance.output_name, "Output device 1");
    assert_eq!(snap.measure.positions[0].takes[0].provenance.unix_time, 0);
    assert_eq!(
        snap.measure.positions[0].takes[0].provenance.calibration.as_ref().map(|(fp, _)| fp.as_str()),
        Some("cal-1")
    );
    // Built-in demo device on position 2 is preserved as non-identifying.
    assert_eq!(snap.measure.positions[1].takes[0].provenance.input_id, DEMO_ID);
    assert_eq!(snap.measure.positions[1].takes[0].provenance.input_name, "Demo microphone (simulated room)");

    // Cross-section position labels.
    assert_eq!(
        snap.bass_graphs.measured_breakdown.as_ref().map(|b| b.source_label.as_str()),
        Some("Measured · Position 1 (2 mic points)")
    );
    assert_eq!(snap.eq_studio.input_summary.as_ref().map(|i| i.source_name.as_str()), Some("Measured · Position 1"));
    assert_eq!(snap.sim_vs_measured.as_ref().map(|c| c.measured_position_name.as_str()), Some("Position 1"));

    // Embedded raw_session is also fully anonymized.
    let raw_sf = snap.raw_session.as_ref().unwrap();
    assert_eq!(raw_sf.saved_unix, 0);
    assert_eq!(raw_sf.next_position, 3);
    let raw_cal = raw_sf.calibration.as_ref().unwrap();
    assert!(raw_cal.serial.is_none());
    assert_eq!(raw_cal.source_name, "cal-1.txt");
    assert_eq!(raw_cal.points.len(), 4);
    assert_eq!(raw_sf.positions[0].name, "Position 1");
    assert_eq!(raw_sf.positions[1].name, "Position 2");
    assert!(raw_sf.positions[0].note.is_empty());
    assert!(raw_sf.positions[0].speaker_notes.is_empty());
    assert_eq!(raw_sf.positions[0].takes[0].provenance.input_id, "input-1");

    // Verify valid numeric temperature and ref_distance survive sanitization cleanly.
    snap.app.settings.temperature = "21.5".to_string();
    snap.app.settings.ref_distance = "2.45m".to_string();
    anonymize_snapshot(&mut snap);
    assert_eq!(snap.app.settings.temperature, "21.5");
    assert_eq!(snap.app.settings.ref_distance, "2.45 m");

    let _ = std::fs::remove_dir_all(&dir);
}
