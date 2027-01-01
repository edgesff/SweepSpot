//! Regression tests for core physics, DSP, and psychoacoustic audit fixes.

use sph_core::analysis::{analyze, AnalysisSettings};
use sph_core::assess::{assess, AssessOptions, ComponentKind, TakeInput};
use sph_core::channels::Role;
use sph_core::insights::{build_report, ReportOptions};
use sph_core::plan::{MeasurementPlan, PlanSettings};
use sph_core::room::Point3;
use sph_core::sim::{simulate_recording, SimRoom};

#[test]
fn multipoint_offcenter_takes_do_not_destroy_center_seat_image_score() {
    let roles = vec![Role::Left, Role::Right];
    let mut room = SimRoom::with_roles(&roles, 11);
    // Symmetric center seat: equal distances to L and R.
    room.mic = Point3::new(room.dims.width * 0.5, 3.2, 1.0);
    room.speakers[0].pos = Point3::new(room.dims.width * 0.5 - 1.1, 1.1, 1.0);
    room.speakers[1].pos = Point3::new(room.dims.width * 0.5 + 1.1, 1.1, 1.0);

    let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
    let rec_center = simulate_recording(&plan.program(), &room);
    let m_center = analyze(&rec_center, room.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    let rep_opts = ReportOptions { roles: roles.clone(), channel_count: 2, ..Default::default() };
    let r_center = build_report(&m_center, None, &rep_opts);

    // Off-center seat 1 (+0.5 m right) and seat 2 (-0.5 m left) -> huge L/R distance asymmetry.
    let mut room_r = room.clone();
    room_r.mic.x += 0.5;
    let rec_r = simulate_recording(&plan.program(), &room_r);
    let m_r = analyze(&rec_r, room_r.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    let r_r = build_report(&m_r, None, &rep_opts);

    let mut room_l = room.clone();
    room_l.mic.x -= 0.5;
    let rec_l = simulate_recording(&plan.program(), &room_l);
    let m_l = analyze(&rec_l, room_l.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    let r_l = build_report(&m_l, None, &rep_opts);

    let opts = AssessOptions::default();
    let single = assess(&[TakeInput { measurement: &m_center, report: &r_center, calibration: None, point: 0 }], &opts);
    let multi = assess(
        &[
            TakeInput { measurement: &m_center, report: &r_center, calibration: None, point: 0 },
            TakeInput { measurement: &m_r, report: &r_r, calibration: None, point: 1 },
            TakeInput { measurement: &m_l, report: &r_l, calibration: None, point: 2 },
        ],
        &opts,
    );

    let img_single = single.components.iter().find(|c| c.kind == ComponentKind::Image).unwrap().value.unwrap();
    let img_multi = multi.components.iter().find(|c| c.kind == ComponentKind::Image).unwrap().value.unwrap();
    assert!(
        (img_single - img_multi).abs() < 1e-9,
        "off-center mic points must not degrade center-seat Image score: single={img_single:.3} multi={img_multi:.3}"
    );
    assert!(img_multi > 0.90, "symmetric center seat should retain high Image score, got {img_multi:.3}");
}

#[test]
fn thd_with_strong_seventh_harmonic_is_not_noise_limited() {
    let fs = 48_000.0;
    let plan = MeasurementPlan::new(48_000, &[0], &PlanSettings::default()).unwrap();
    let prog = plan.program();
    // Apply memoryless odd-order nonlinearity normalized to the sweep's peak amplitude so
    // strong 3rd (~2%) and 7th (~1%) harmonics are present cleanly.
    let peak = prog.signal.iter().fold(0.0f64, |m, &v| m.max((v as f64).abs())).max(1e-6);
    let mut rec = vec![0.0f32; prog.signal.len() + 2400];
    let delay = 1200usize;
    for (i, &s) in prog.signal.iter().enumerate() {
        let x = s as f64 / peak;
        let y = x + 0.08 * x.powi(3) + 0.12 * x.powi(7);
        rec[i + delay] = (y * peak * 0.5) as f32;
    }
    let m = analyze(&rec, fs, &plan, &AnalysisSettings::default()).unwrap();
    let mid_pts: Vec<_> = m.thd.iter().filter(|p| (100.0..=2_000.0).contains(&p.freq_hz)).collect();
    assert!(!mid_pts.is_empty());
    for p in &mid_pts {
        assert!(
            !p.noise_limited,
            "strong odd-order distortion at {:.0} Hz should not be flagged noise_limited (pct={:.3}%)",
            p.freq_hz, p.percent
        );
        assert!(p.percent > 0.5 && p.percent < 10.0, "unexpected THD at {:.0} Hz: {:.3}%", p.freq_hz, p.percent);
    }
}

#[test]
fn rate_mismatch_with_zero_drift_and_nonzero_drift_both_succeed() {
    let mut room = SimRoom::typical(2, 19);
    room.input_rate = 44_100.0;
    room.drift_ppm = 0.0;
    let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
    let rec0 = simulate_recording(&plan.program(), &room);
    let m0 = analyze(&rec0, room.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    assert!(m0.clock_drift_ppm.abs() < 2.0, "zero drift mismatch: {}", m0.clock_drift_ppm);

    room.drift_ppm = 75.0;
    let rec1 = simulate_recording(&plan.program(), &room);
    let m1 = analyze(&rec1, room.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    assert!((m1.clock_drift_ppm - 75.0).abs() < 3.0, "75 ppm drift mismatch: {}", m1.clock_drift_ppm);
}

#[test]
fn bass_ringing_preserves_long_decay_beating_modes_and_ignores_silent_bands() {
    use sph_core::groupdelay::{bass_ringing_decays, ringing_decays, TimeFrequencyMap};
    use sph_core::response::window_ir;
    use std::f64::consts::PI;

    let fs = 48_000.0;
    let s = AnalysisSettings::default();
    let n = (1.5 * fs) as usize;
    let peak = (0.10 * fs) as usize;
    // 1. Single 60 Hz mode with true 20 dB decay = 320 ms (exp(-t / tau), 20 dB = ln(10) * tau).
    let tau = 0.320 / 10f64.ln();
    let mut ir = vec![0.0; n];
    ir[peak] = 1.0;
    for (k, slot) in ir[peak..n].iter_mut().enumerate() {
        let t = k as f64 / fs;
        *slot += 0.25 * (-t / tau).exp() * (2.0 * PI * 60.0 * t).sin();
    }
    let (win, wp) = window_ir(&ir, peak as f64, fs, s.ir_pre_s, s.ir_post_s);
    let decays = bass_ringing_decays(&win, wp, fs);
    let at60 = decays.iter().min_by(|a, b| (a.freq_hz - 60.0).abs().total_cmp(&(b.freq_hz - 60.0).abs())).unwrap();
    assert!(
        at60.decay_ms > 260.0 && at60.decay_ms < 380.0,
        "default ir_post_s should preserve 320 ms decay at 60 Hz, got {:.1} ms (open={})",
        at60.decay_ms,
        at60.open
    );

    // 2. Two beating modes (58 Hz + 62 Hz, beat null at 125 ms) with 300 ms decay: backward scan
    //    must not stop at the 125 ms beat null.
    let tau_beat = 0.300 / 10f64.ln();
    let mut ir_beat = vec![0.0; n];
    ir_beat[peak] = 1.0;
    for (k, slot) in ir_beat[peak..n].iter_mut().enumerate() {
        let t = k as f64 / fs;
        let env = (-t / tau_beat).exp();
        *slot += 0.2 * env * ((2.0 * PI * 58.0 * t).sin() + (2.0 * PI * 62.0 * t).sin());
    }
    let (win_b, wp_b) = window_ir(&ir_beat, peak as f64, fs, s.ir_pre_s, s.ir_post_s);
    let decays_b = bass_ringing_decays(&win_b, wp_b, fs);
    let at60_b = decays_b.iter().min_by(|a, b| (a.freq_hz - 60.0).abs().total_cmp(&(b.freq_hz - 60.0).abs())).unwrap();
    assert!(at60_b.decay_ms > 220.0, "beating modes must not truncate at 125 ms null, got {:.1} ms", at60_b.decay_ms);

    // 3. Silent band (-200 dB floor) must report 0 ms, open = false (not 400 ms open = true).
    let map =
        TimeFrequencyMap { freqs: vec![50.0], times_ms: vec![0.0, 100.0, 200.0, 400.0], values_db: vec![-200.0; 4] };
    let silent = ringing_decays(&map, 8.0);
    assert_eq!(silent[0].decay_ms, 0.0);
    assert!(!silent[0].open);
}

#[test]
fn empty_spectrum_and_sub_bin_smooth_band_db_behave_safely() {
    use sph_core::response::Spectrum;
    use sph_core::sum::smooth_band_db;

    let empty = Spectrum::from_power(Vec::new(), 1.0);
    let vals = empty.smoothed_db(&[50.0, 1000.0], 6.0, None);
    assert_eq!(vals.len(), 2);
    assert!(vals.iter().all(|v| v.is_finite()));

    // Sub-bin 1/12-octave query at 20.5 Hz (df = 2.0 Hz -> bin 10.25) should interpolate between
    // bin 10 (1.0) and bin 11 (9.0) -> 3.0 (+4.77 dB), not snap upward to bin 11 (+9.54 dB).
    let mut pw = vec![1.0; 30];
    pw[11] = 9.0;
    let out = smooth_band_db(&pw, 0, 2.0, &[20.5], 12.0);
    let expected = 10.0 * 3.0_f64.log10();
    assert!((out[0] - expected).abs() < 0.05, "got {:.2} dB vs expected {:.2} dB", out[0], expected);
}

#[test]
fn parabolic_offset_rejects_concave_up_and_calibration_distinguishes_umik_vs_generic() {
    use sph_core::calibration::Calibration;
    use sph_core::level::spl_offset_from_calibration;
    use sph_core::timing::parabolic_offset;

    // Concave-up triplet (minimum at center) must return 0.0, not step toward a trough.
    assert_eq!(parabolic_offset(5.0, 1.0, 4.0), 0.0);
    assert!(parabolic_offset(1.0, 5.0, 2.0) > 0.0);

    // UMIK-1 & UMIK-2 apply +30 dB REW correction; generic mic uses literal 94 - sens_factor.
    let umik = Calibration::parse("\"Sens Factor =-2.0dB, SERNO: 7012345\"\n1000 0.0\n", "7012345.txt").unwrap();
    assert!(umik.is_umik());
    assert!((spl_offset_from_calibration(&umik).unwrap() - 126.0).abs() < 1e-9);

    let generic = Calibration::parse("\"Sens Factor =-35.0dB\"\n1000 0.0\n", "dayton_umm6.txt").unwrap();
    assert!(!generic.is_umik());
    assert!((spl_offset_from_calibration(&generic).unwrap() - 129.0).abs() < 1e-9);
}

#[test]
fn shared_sub_detection_tolerates_half_db_lr_summing_mismatch_and_extraction_handles_level_drift() {
    use sph_core::stereo_sub::{detect_shared_sub, extract_stereo_sub};

    let mut room = SimRoom::stereo_shared_sub(33);
    // Simulate a realistic 0.45 dB L/R analog summing trim mismatch in the subwoofer plate amp.
    room.speakers[0].gain_db = 0.0;
    room.speakers[1].gain_db = 0.45;
    let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
    let rec = simulate_recording(&plan.program(), &room);
    let m = analyze(&rec, room.input_rate, &plan, &AnalysisSettings::default()).unwrap();
    let det = detect_shared_sub(&m, 0, 1).unwrap();
    assert!(det.detected, "0.45 dB L/R mismatch should still detect shared sub: {det:?}");

    // Two-pass extraction with +0.5 dB Pass-2 level drift should normalize HF gain before subtracting.
    let mut p1 = SimRoom::stereo_shared_sub(34);
    p1.shared_sub.as_mut().unwrap().muted = true;
    let rec1 = simulate_recording(&plan.program(), &p1);
    let m1 = analyze(&rec1, p1.input_rate, &plan, &AnalysisSettings::default()).unwrap();

    let mut p2 = SimRoom::stereo_shared_sub(34);
    p2.gain_db += 0.5;
    p2.seed += 1;
    let rec2 = simulate_recording(&plan.program(), &p2);
    let m2 = analyze(&rec2, p2.input_rate, &plan, &AnalysisSettings::default()).unwrap();

    let res = extract_stereo_sub(&m1, &m2, 0, 1, 2).expect("extraction with 0.5 dB drift succeeds");
    assert!(res.sub_snr_db > 20.0, "sub SNR too low after gain-normalized subtraction: {}", res.sub_snr_db);
}

#[test]
fn samples_f32_codec_rejects_truncated_byte_lengths() {
    #[derive(serde::Deserialize)]
    struct Wrap {
        #[serde(with = "sph_core::codec::samples_f32")]
        _v: Vec<f32>,
    }
    // 3 bytes ("AAAA") -> 3 % 4 != 0 must fail cleanly.
    let bad = r#"{"_v":"AAAA"}"#;
    assert!(serde_json::from_str::<Wrap>(bad).is_err());
}

#[test]
fn heatmap_at_current_cell_matches_analyze_with_auto_align_and_auto_crossover() {
    use sph_core::planner::{heatmap, Layout, LayoutPreset, MapKind};
    use sph_core::room::RoomDims;
    use std::sync::atomic::AtomicBool;

    let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
    lay.auto_align_subs = true;
    lay.auto_crossover = true;
    // Place sub asymmetrically so auto-align picks a non-trivial delay/polarity/gain.
    if let Some(sub) = lay.speakers.iter_mut().find(|s| s.role.is_sub()) {
        sub.pos = Point3::new(0.4, 5.2, 0.25);
    }
    let cancel = AtomicBool::new(false);
    let hm = heatmap(&lay, MapKind::Seat, 0.25, &cancel).expect("seat heatmap");
    // Find the cell closest to the current seat (cell i has center (i + 0.5) * width / nx).
    let ix = ((lay.seat.x / lay.room.width * hm.nx as f64).floor() as isize).clamp(0, hm.nx as isize - 1) as usize;
    let iy = ((lay.seat.y / lay.room.length * hm.ny as f64).floor() as isize).clamp(0, hm.ny as isize - 1) as usize;
    let cell_val = hm.values[iy * hm.nx + ix];
    assert!(cell_val.is_finite(), "current seat cell must be finite");
    let cur = hm.current.expect("hm.current");
    assert!(
        (cell_val - cur).abs() < 4.0,
        "seat heatmap at current cell ({cell_val:.1}) diverged from hm.current ({cur:.1}) with auto_align_subs",
    );
}

#[test]
fn double_gable_with_bay_validates_main_box_slope_run_and_has_unique_ceiling_kinds() {
    use sph_core::planner::WindowSpec;
    use sph_core::room::{Bay, RoomDims, SlopeWall};

    let bay = Bay {
        wall: SlopeWall::Left,
        offset: 0.0,
        opening: 2.0,
        front: 1.4,
        depth: 1.0,
        head_gap: 0.05,
        glass: WindowSpec::default(),
    };
    let room = RoomDims::double_gable(5.0, 6.0, 1.4, 2.8, 2.45).with_bay(Some(bay));
    // Main box width is 5.0 - 1.0 = 4.0 m -> max slope_run is 2.0 m, so 2.45 m is invalid!
    assert!(!room.is_valid(), "slope_run=2.45 exceeds half of main box width 4.0");

    // Valid apex DoubleGable with bay (slope_run = 2.0 == 0.5 * 4.0 -> 4 main slope planes + bay plane).
    let apex = RoomDims::double_gable(5.0, 6.0, 1.4, 2.8, 2.0).with_bay(Some(bay));
    assert!(apex.is_valid());
    let planes = apex.ceiling_planes();
    for (i, a) in planes.iter().enumerate() {
        for b in &planes[i + 1..] {
            assert_ne!(a.kind, b.kind, "duplicate RoomPlaneKind in ceiling_planes: {planes:?}");
        }
    }
}

#[test]
fn seat_only_optimizer_recenters_seat_between_asymmetric_fixed_mains() {
    use sph_core::planner::{optimize, Layout, LayoutPreset, OptimizeWhat};
    use sph_core::room::RoomDims;
    use std::sync::atomic::AtomicBool;

    let mut lay = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
    // Shift fixed L/R speakers right by +0.7 m (midpoint at x = 3.2 m), seat starts at room center x = 2.5 m.
    lay.seat = Point3::new(2.5, 3.2, 1.0);
    lay.speakers[0].pos = Point3::new(2.2, 1.0, 1.0);
    lay.speakers[1].pos = Point3::new(4.2, 1.0, 1.0);
    let cancel = AtomicBool::new(false);
    let opt = optimize(&lay, OptimizeWhat { seat: true, mains: false, subs: false }, &cancel).unwrap();
    assert!(
        opt.seat.x > 2.8,
        "seat-only optimizer must unlock seat.x when fixed mains are off-center, got x={:.2}",
        opt.seat.x
    );
}

#[test]
fn bass_decay_ignores_above_modal_diffuse_reverb_and_tracks_real_modes() {
    use sph_core::analysis::{Measurement, SpeakerCapture};
    use std::f64::consts::PI;

    let fs = 48_000.0;
    let len = 32_768usize;
    let peak = 2_048usize;

    let synth_ir = |mode_t20_s: f64| -> Vec<f64> {
        let mut ir = vec![0.0; len];
        ir[peak] = 1.0;
        let tau_mode = mode_t20_s / 10f64.ln();
        // Normal diffuse upper-bass reverb at 290 Hz (T20 = 150 ms => RT60 = 0.45 s):
        // previously hijacked BassDecay and pinned every position to 0.0.
        let tau_diff = 0.150 / 10f64.ln();
        for (k, slot) in ir[peak..len].iter_mut().enumerate() {
            let t = k as f64 / fs;
            *slot += 0.22 * (-t / tau_mode).exp() * (2.0 * PI * 75.0 * t).sin();
            *slot += 0.18 * (-t / tau_diff).exp() * (2.0 * PI * 290.0 * t).sin();
        }
        ir
    };

    let run = |mode_t20_s: f64| {
        let ir = synth_ir(mode_t20_s);
        let mk_cap = |ch| SpeakerCapture {
            channel: ch,
            ir: ir.clone(),
            peak_in_ir: peak as f64,
            delay_s: 0.0,
            start_s: -(peak as f64) / fs,
            peak_amplitude: 1.0,
            snr_db: 70.0,
        };
        let m = Measurement {
            fs,
            input_rate: fs,
            reference_channel: 0,
            speakers: vec![mk_cap(0), mk_cap(1)],
            reference_last: None,
            probes: Vec::new(),
            thd: Vec::new(),
            clock_drift_ppm: 0.0,
            latency_s: 0.05,
            repeatability_db: Some(0.05),
            input_peak_dbfs: -15.0,
            sweep_band_hz: Some((10.0, 20_000.0)),
        };
        let ro = ReportOptions { roles: vec![Role::Left, Role::Right], channel_count: 2, ..Default::default() };
        let rep = build_report(&m, None, &ro);
        let a = assess(
            &[TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 }],
            &AssessOptions::default(),
        );
        let decay_q = a.components.iter().find(|c| c.kind == ComponentKind::BassDecay).unwrap().value.unwrap();
        let ring = a.system.as_ref().unwrap().ringing.unwrap();
        (decay_q, ring)
    };

    let (q_boomy, r_boomy) = run(0.280);
    let (q_clean, r_clean) = run(0.160);
    assert!(
        r_boomy.freq_hz <= 200.0 + 1e-6 && (r_boomy.freq_hz - 75.0).abs() < 20.0 && r_boomy.decay_ms > 230.0,
        "must catch the 75 Hz mode instead of 290 Hz diffuse reverb: {r_boomy:?}"
    );
    assert!(r_clean.freq_hz <= 200.0 + 1e-6, "clean placement must stay inside modal band <= 200 Hz: {r_clean:?}");
    assert!(q_clean > 0.70, "well-damped modal bass should score > 0.70, got {q_clean:.3}");
    assert!(
        q_clean > q_boomy + 0.15,
        "shorter 75 Hz modal decay must score clearly higher: clean={q_clean:.3} boomy={q_boomy:.3}"
    );
}

#[test]
fn planner_scores_early_reflections_and_avoids_false_100_on_cramped_walls() {
    use sph_core::freq_limits::RatingFreqLimits;
    use sph_core::planner::{
        analyze as plan_analyze, heatmap, Layout, LayoutPreset, MapKind, Panel, SpeakerKind, Wall, PANEL_WIDTH_M,
    };
    use sph_core::room::RoomDims;
    use sph_core::score::EqPlan;
    use std::sync::atomic::AtomicBool;

    // Reproduce the cramped layout: 3.8 × 4.3 × 2.62 m, speakers 30 cm from side walls,
    // seat 40 cm from rear wall, Full EQ.
    let room = RoomDims::new(3.8, 4.3, 2.62);
    let mut cramped = Layout::preset(room, LayoutPreset::StereoSub);
    cramped.area = 0;
    cramped.eq = EqPlan::Full;
    cramped.seat = Point3::new(1.90, 0.40, 0.90);
    cramped.speakers[0].pos = Point3::new(3.50, 2.94, 1.0);
    cramped.speakers[0].kind = SpeakerKind::Tower;
    cramped.speakers[1].pos = Point3::new(0.30, 2.94, 1.0);
    cramped.speakers[1].kind = SpeakerKind::Tower;
    cramped.speakers[2].pos = Point3::new(3.57, 3.91, 0.30);

    let a_cramped = plan_analyze(&cramped);
    let refl_cramped = a_cramped.scores.reflections.expect("early reflections scored");
    assert!(refl_cramped < 35.0, "30 cm side / 40 cm rear must score poorly on reflections, got {refl_cramped:.1}");
    assert!(
        a_cramped.scores.overall < 95.0,
        "cramped untreated layout must not report a deceptive 100 overall: {:.1}",
        a_cramped.scores.overall
    );

    // Moving speakers away from side walls and pulling seat off rear wall improves reflection score.
    let mut airy = cramped.clone();
    airy.seat = Point3::new(1.90, 1.25, 0.90);
    airy.speakers[0].pos = Point3::new(2.90, 3.20, 1.0);
    airy.speakers[1].pos = Point3::new(0.90, 3.20, 1.0);
    let a_airy = plan_analyze(&airy);
    assert!(
        a_airy.scores.reflections.unwrap() > refl_cramped + 10.0,
        "moving off walls must improve reflection score: cramped={refl_cramped:.1} airy={:.1}",
        a_airy.scores.reflections.unwrap()
    );

    // Adding acoustic panels at side-wall and rear-wall reflection points improves reflection score.
    let mut paneled = cramped.clone();
    for r in &a_cramped.reflections {
        let at = if matches!(r.wall, Wall::Left | Wall::Right) { r.y } else { r.x };
        paneled.panels.push(Panel { wall: r.wall, at, width: PANEL_WIDTH_M, coord: None });
    }
    paneled.panels.push(Panel { wall: Wall::Front, at: 1.90, width: 1.6, coord: None });
    let a_paneled = plan_analyze(&paneled);
    assert!(
        a_paneled.scores.reflections.unwrap() > refl_cramped + 15.0,
        "panels must improve reflection score: before={refl_cramped:.1} after={:.1}",
        a_paneled.scores.reflections.unwrap()
    );

    // Bass-only rating limits omit early reflections cleanly.
    let mut bass_only = cramped.clone();
    bass_only.rating_limits = RatingFreqLimits::new(Some(30.0), Some(200.0));
    assert_eq!(plan_analyze(&bass_only).scores.reflections, None);

    // Seat & speaker heatmaps agree with analyze() with reflections included.
    let mut fixed = cramped.clone();
    fixed.auto_align_subs = false;
    fixed.auto_crossover = false;
    let cancel = AtomicBool::new(false);
    let hm_seat = heatmap(&fixed, MapKind::Seat, 3.0, &cancel).unwrap();
    let (bx, by) = hm_seat.best.unwrap();
    let mut at = fixed.clone();
    (at.seat.x, at.seat.y) = (bx, by);
    let ix = ((bx / room.width * hm_seat.nx as f64) as usize).min(hm_seat.nx - 1);
    let iy = ((by / room.length * hm_seat.ny as f64) as usize).min(hm_seat.ny - 1);
    let cell = hm_seat.values[iy * hm_seat.nx + ix];
    let direct = plan_analyze(&at).scores.overall / 100.0;
    assert!((cell - direct).abs() < 1e-6, "seat heatmap {cell} != analyze {direct}");
}

#[test]
fn disabled_main_speakers_are_excluded_from_planner_acoustics_heatmaps_and_optimize() {
    use sph_core::acoustics::{self, SimOptions};
    use sph_core::planner::{
        analyze as plan_analyze, heatmap, optimize, Layout, LayoutPreset, MapKind, ObjectKind, OptimizeWhat, RoomObject,
    };
    use sph_core::room::RoomDims;
    use std::sync::atomic::AtomicBool;

    let room = RoomDims::new(4.5, 6.0, 2.6);
    let mut base = Layout::preset(room, LayoutPreset::StereoSub);
    base.auto_align_subs = false;
    base.auto_crossover = false;
    // Put a blocking cabinet right in front of Right so occlusion would fire if Right remained active.
    let r_pos = base.speakers[1].pos;
    base.objects.push(RoomObject::sized(ObjectKind::Cabinet, r_pos.x - 0.3, r_pos.y + 0.35, 0.6, 0.4));

    let mut disabled = base.clone();
    disabled.speakers[1].disabled = true;

    let mut removed = base.clone();
    removed.speakers.remove(1);

    let a_dis = plan_analyze(&disabled);
    let a_rem = plan_analyze(&removed);
    assert_eq!(a_dis.scores.image, None, "disabling Right must disable stereo image scoring");
    assert!(
        (a_dis.scores.overall - a_rem.scores.overall).abs() < 1e-9,
        "overall score mismatch: disabled={} vs removed={}",
        a_dis.scores.overall,
        a_rem.scores.overall
    );
    assert!(a_dis.boundaries.iter().all(|b| b.speaker != 1), "disabled Right must not appear in boundaries");
    assert!(a_dis.reflections.iter().all(|r| r.speaker != 1), "disabled Right must not appear in side reflections");
    assert!(a_dis.end_reflections.iter().all(|r| r.speaker != 1), "disabled Right must not appear in end reflections");
    assert!(a_dis.floor_reflections.iter().all(|r| r.speaker != 1), "disabled Right must not appear in floor bounce");
    assert!(
        a_dis.ceiling_reflections.iter().all(|r| r.speaker != 1),
        "disabled Right must not appear in ceiling bounce"
    );
    assert!(a_dis.occluded.iter().all(|o| o.speaker != 1), "disabled Right must not appear in occluded list");
    for (p1, p2) in a_dis.curve.iter().zip(&a_rem.curve) {
        assert!((p1.1 - p2.1).abs() < 1e-9, "bass curve diverged at {} Hz: {} vs {}", p1.0, p1.1, p2.1);
    }

    // 3D ray acoustics & clarity map must skip disabled main speakers.
    let cancel = AtomicBool::new(false);
    let opts = SimOptions::default();
    let sim_dis = acoustics::simulate(&disabled, &opts, &cancel).unwrap();
    let sim_rem = acoustics::simulate(&removed, &opts, &cancel).unwrap();
    assert_eq!(sim_dis.speakers.len(), 1);
    assert_eq!(sim_dis.speakers[0].speaker, 0);
    for (c1, c2) in sim_dis.c50.iter().zip(&sim_rem.c50) {
        assert!((c1 - c2).abs() < 1e-6, "C50 diverged: {c1} vs {c2}");
    }

    let xs = [1.0, 2.25, 3.5];
    let ys = [2.0, 3.5, 4.5];
    let (cmap_dis, cur_dis) = acoustics::clarity_map(&disabled, &xs, &ys, &cancel).unwrap();
    let (cmap_rem, cur_rem) = acoustics::clarity_map(&removed, &xs, &ys, &cancel).unwrap();
    assert!((cur_dis - cur_rem).abs() < 1e-6, "clarity current diverged: {cur_dis} vs {cur_rem}");
    for (v1, v2) in cmap_dis.iter().zip(&cmap_rem) {
        if v1.is_nan() && v2.is_nan() {
            continue;
        }
        assert!((v1 - v2).abs() < 1e-6, "clarity map diverged: {v1} vs {v2}");
    }

    // Seat heatmap must match removed layout (no phantom keep-out or bass/boundary contribution).
    let hm_dis = heatmap(&disabled, MapKind::Seat, 0.4, &cancel).unwrap();
    let hm_rem = heatmap(&removed, MapKind::Seat, 0.4, &cancel).unwrap();
    assert_eq!(hm_dis.best, hm_rem.best);
    for (v1, v2) in hm_dis.values.iter().zip(&hm_rem.values) {
        if v1.is_nan() && v2.is_nan() {
            continue;
        }
        assert!((v1 - v2).abs() < 1e-6, "seat heatmap diverged: {v1} vs {v2}");
    }

    // Disabled front speaker placed behind the seat must not invalidate optimizer candidates.
    let mut behind = disabled.clone();
    behind.objects.clear();
    behind.speakers[1].pos = Point3::new(behind.seat.x, behind.room.length - 0.4, 1.0);
    let before_score = plan_analyze(&behind).scores.overall;
    let opt = optimize(&behind, OptimizeWhat { seat: true, mains: false, subs: false }, &cancel)
        .expect("optimizer should not be blocked by disabled front speaker behind seat");
    assert!(plan_analyze(&opt).scores.overall >= before_score - 1e-6);

    // Disabling every speaker produces a clean zeroed analysis and empty 3D acoustics.
    let mut all_off = Layout::preset(room, LayoutPreset::Stereo);
    for sp in &mut all_off.speakers {
        sp.disabled = true;
    }
    let a_off = plan_analyze(&all_off);
    assert_eq!(a_off.scores.overall, 0.0);
    assert_eq!(a_off.scores.boundary, 0.0);
    assert!(a_off.boundaries.is_empty());
    assert!(a_off.reflections.is_empty());
    assert!(a_off.floor_reflections.is_empty());
    assert!(a_off.ceiling_reflections.is_empty());
    assert!(a_off.seat_spread.is_none());
    assert!(a_off.curve.iter().all(|&(_, db)| db == 0.0));
    let sim_off = acoustics::simulate(&all_off, &opts, &cancel).unwrap();
    assert!(sim_off.speakers.is_empty());
}

#[test]
fn h12_to_h18_dsp_and_eq_regressions() {
    use sph_core::eq::{
        export, input_from_planner_layout, optimize_eq, psycho, ChannelEq, EqConfig, EqFilter, EqMetrics, EqMode,
        EqResult, FilterKind, MimoFirMatrix, MimoTapEntry,
    };
    use sph_core::planner::{Layout, LayoutPreset};
    use sph_core::room::RoomDims;
    use sph_core::sub_config::SubTune;
    use sph_core::sweep::SweepSpec;

    // H12: narrow 205–1500 Hz sweep on 1 speaker must not produce a zero/negative fast_tail lever arm.
    let ps = PlanSettings {
        sweep: SweepSpec { f_start: 205.0, f_end: 1_500.0, duration_s: 3.0, ..SweepSpec::default() },
        ..PlanSettings::default()
    };
    let narrow_plan = MeasurementPlan::fast_tail(48_000, &[0], &ps).unwrap();
    let mut room = SimRoom::typical(1, 77);
    room.drift_ppm = 40.0;
    let rec = simulate_recording(&narrow_plan.program(), &room);
    let m = analyze(&rec, room.input_rate, &narrow_plan, &AnalysisSettings::default()).unwrap();
    assert!((m.clock_drift_ppm - 40.0).abs() < 4.0, "narrow fast_tail drift mismatch: {}", m.clock_drift_ppm);

    // H13 & H14: negative channel delay does not truncate IR energy, and SubTune::phase_deg propagates.
    let mut lay = Layout::preset(RoomDims::new(4.2, 5.4, 2.6), LayoutPreset::StereoSub);
    lay.auto_align_subs = false;
    let sub = lay.speakers.iter_mut().find(|s| s.role.is_sub()).unwrap();
    sub.sub_tune = SubTune::default();
    sub.sub_tune.delay_ms = -15.0;
    sub.sub_tune.set_phase_deg(90.0);
    let inp90 = input_from_planner_layout(&lay, 48_000.0).unwrap();
    let sub_in = inp90.channels.iter().find(|c| c.is_sub).unwrap();
    assert!((sub_in.base_phase_deg - 90.0).abs() < 1e-6);
    assert!(!sub_in.base_invert);

    let ch_zero: Vec<ChannelEq> = inp90
        .channels
        .iter()
        .map(|c| ChannelEq {
            channel: c.channel,
            label: c.label.clone(),
            is_sub: c.is_sub,
            delay_ms: 0.0,
            gain_db: 0.0,
            invert: false,
            phase_deg: 0.0,
            filters: vec![],
        })
        .collect();
    let mut ch_neg = ch_zero.clone();
    ch_neg.iter_mut().find(|c| c.is_sub).unwrap().delay_ms = -15.0;
    let (_, _, per0) = psycho::simulate_system_irs(&inp90, &ch_zero, &[], None);
    let (_, _, per_neg) = psycho::simulate_system_irs(&inp90, &ch_neg, &[], None);
    let e0: f64 = per0[2].2.iter().map(|v| v * v).sum();
    let e_neg: f64 = per_neg[2].2.iter().map(|v| v * v).sum();
    assert!(e_neg > 0.9 * e0, "negative delay truncated sub IR energy: e_neg={e_neg} vs e0={e0}");

    // H15 & H16: CamillaDSP non-contiguous hardware channel + MIMO mixers, APO Side L/R, REW filter codes.
    let non_contig = EqResult {
        config: EqConfig { mode: EqMode::MimoArt, ..EqConfig::default() },
        channels: vec![
            ChannelEq {
                channel: 0,
                label: "Front Left".into(),
                is_sub: false,
                delay_ms: 0.0,
                gain_db: 0.0,
                invert: false,
                phase_deg: 0.0,
                filters: vec![EqFilter {
                    id: 1,
                    channel: Some(0),
                    kind: FilterKind::LowShelf,
                    freq_hz: 100.0,
                    gain_db: 2.0,
                    q: 0.71,
                    enabled: true,
                }],
            },
            ChannelEq {
                channel: 3,
                label: "Side Left".into(),
                is_sub: false,
                delay_ms: 1.5,
                gain_db: 0.0,
                invert: false,
                phase_deg: 0.0,
                filters: vec![EqFilter {
                    id: 2,
                    channel: Some(3),
                    kind: FilterKind::HighPass,
                    freq_hz: 20.0,
                    gain_db: 0.0,
                    q: 0.707,
                    enabled: true,
                }],
            },
            ChannelEq {
                channel: 5,
                label: "Sub 1".into(),
                is_sub: true,
                delay_ms: 2.0,
                gain_db: -3.0,
                invert: false,
                phase_deg: 180.0,
                filters: vec![EqFilter {
                    id: 3,
                    channel: Some(5),
                    kind: FilterKind::AllPass1,
                    freq_hz: 60.0,
                    gain_db: 0.0,
                    q: 0.707,
                    enabled: true,
                }],
            },
        ],
        shared_filters: vec![],
        mimo_fir: Some(MimoFirMatrix {
            fs: 48_000.0,
            tap_len: 1024,
            causal_delay_samples: 256,
            active_band_hz: (20.0, 150.0),
            embeds_channel_dsp: true,
            entries: vec![MimoTapEntry {
                from_channel: 0,
                to_channel: 0,
                from_label: "L".into(),
                to_label: "L".into(),
                taps: vec![0.0; 1024],
                energy_share: 1.0,
                peak_gain_db: 0.0,
            }],
        }),
        grid_hz: vec![100.0],
        before_system_db: vec![0.0],
        after_system_db: vec![0.0],
        target_aligned_db: vec![0.0],
        target_lo_db: vec![0.0],
        target_hi_db: vec![0.0],
        filter_transfer_db: vec![0.0],
        before_seats_db: vec![],
        after_seats_db: vec![],
        decay_grid_hz: vec![],
        before_decay: vec![],
        after_decay: vec![],
        gd_grid_hz: vec![],
        before_gd: Default::default(),
        after_gd: Default::default(),
        per_channel_before_db: vec![],
        per_channel_after_db: vec![],
        metrics: EqMetrics::default(),
    };
    let yaml_bb = export::export_camilladsp_yaml(&non_contig, &[(0, 0, "l.wav".into()), (5, 5, "s.wav".into())]);
    assert!(yaml_bb.contains("channels: 6"), "must size CamillaDSP to max hw channel + 1:\n{yaml_bb}");
    assert!(yaml_bb.contains("bass_bus:"), "2.1 MIMO ART must emit bass_bus mixer:\n{yaml_bb}");
    let yaml_mx =
        export::export_camilladsp_yaml(&non_contig, &[(0, 5, "l_to_s.wav".into()), (3, 5, "sl_to_s.wav".into())]);
    assert!(
        yaml_mx.contains("mimo_fanout:") && yaml_mx.contains("mimo_sum:"),
        "off-diagonal MIMO must emit fanout/sum mixers"
    );

    let apo = export::export_equalizer_apo(&non_contig, None);
    assert!(apo.contains("Channel: SL"), "Side Left must map to SL, not L:\n{apo}");
    assert!(apo.contains("Copy: LFE=-1*LFE"), "180 deg phase_deg must export invert:\n{apo}");

    let rew = export::export_rew_peq(&non_contig);
    assert!(rew.contains("ON LSQ"), "LowShelf must use LSQ:\n{rew}");
    assert!(rew.contains("ON HPQ") && !rew.contains("ON HPQ Fc    20.0 Hz  Gain"), "HPQ must omit Gain:\n{rew}");
    assert!(rew.contains("# Unsupported in REW Generic PEQ"), "AllPass1 must be commented out:\n{rew}");

    // H18: MIMO ART preserves baseline channel gain above f_blend_hi.
    let mut lay_art = Layout::preset(RoomDims::new(4.2, 5.4, 2.6), LayoutPreset::StereoSub);
    lay_art.auto_align_subs = false;
    lay_art.speakers[0].sub_tune.gain_db = 0.0;
    let mut inp_art = input_from_planner_layout(&lay_art, 48_000.0).unwrap();
    inp_art.channels[0].base_gain_db = -6.0;
    let art_res =
        optimize_eq(&inp_art, &EqConfig { mode: EqMode::MimoArt, art_ceiling_hz: 120.0, ..EqConfig::default() });
    let hi_idx = art_res.grid_hz.iter().position(|&f| f >= 2_000.0).unwrap();
    assert!(
        (art_res.after_system_db[hi_idx] - art_res.before_system_db[hi_idx]).abs() < 1.0,
        "MIMO ART must preserve baseline trim above blend band: before={} after={}",
        art_res.before_system_db[hi_idx],
        art_res.after_system_db[hi_idx]
    );
}

#[test]
fn h20_to_h29_geometry_acoustics_and_planner_regressions() {
    use sph_core::acoustics::{self, SimOptions};
    use sph_core::coupled_space::CoupledSpace;
    use sph_core::panel_type::PanelType;
    use sph_core::planner::{
        analyze as plan_analyze, heatmap, preview_layout_for_action, Layout, LayoutPreset, MapKind, ObjectKind,
        RoomObject, TipAction, WallConstruction,
    };
    use sph_core::room::{Bay, CutoutCorner, Footprint, RoomDims, SlopeWall};
    use std::sync::atomic::AtomicBool;

    let cancel = AtomicBool::new(false);
    let room = RoomDims::new(4.6, 5.8, 2.6);

    // H20: DiningTable has open-underneath clearance matching Desk in 3D ray acoustics.
    let mut lay_table = Layout::preset(room, LayoutPreset::Stereo);
    lay_table.objects.push(RoomObject::sized(ObjectKind::DiningTable, 1.5, 2.0, 1.6, 0.9));
    let mut lay_desk = Layout::preset(room, LayoutPreset::Stereo);
    lay_desk.objects.push(RoomObject::sized(ObjectKind::Desk, 1.5, 2.0, 1.6, 0.9));
    let sim_t = acoustics::simulate(&lay_table, &SimOptions { rays: 1500, seed: 42 }, &cancel).unwrap();
    let sim_d = acoustics::simulate(&lay_desk, &SimOptions { rays: 1500, seed: 42 }, &cancel).unwrap();
    assert!((sim_t.rt_mid() - sim_d.rt_mid()).abs() < 0.08, "DiningTable vs Desk RT60 diverged");

    // H21: CoupledSpace::SmallHall reduces aperture loss and raises 3D RT60 vs FreeSpace.
    let mut lay_free = Layout::preset(room, LayoutPreset::Stereo);
    let mut open_free = RoomObject::sized(ObjectKind::Opening, 0.0, 2.0, 0.14, 1.8);
    open_free.coupled = CoupledSpace::FreeSpace;
    lay_free.objects.push(open_free);
    let mut lay_hall = Layout::preset(room, LayoutPreset::Stereo);
    let mut open_hall = open_free;
    open_hall.coupled = CoupledSpace::SmallHall;
    lay_hall.objects.push(open_hall);
    let sim_free = acoustics::simulate(&lay_free, &SimOptions { rays: 1500, seed: 7 }, &cancel).unwrap();
    let sim_hall = acoustics::simulate(&lay_hall, &SimOptions { rays: 1500, seed: 7 }, &cancel).unwrap();
    assert!(
        sim_hall.eyring[2] > sim_free.eyring[2] + 0.01,
        "CoupledSpace::SmallHall must raise Eyring RT60 vs FreeSpace: {} vs {}",
        sim_hall.eyring[2],
        sim_free.eyring[2]
    );

    // H22: contains_xy rejects NaN and RoomDims::clamp returns finite inside coordinates on L-shape.
    let l_room = RoomDims::new(5.0, 6.0, 2.6)
        .with_footprint(Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2.0, cut_length: 2.5 })
        .normalized();
    assert!(!l_room.contains_xy(f64::NAN, 1.0));
    let clamped = l_room.clamp(Point3::new(f64::NAN, f64::NAN, f64::NAN), 0.1);
    assert!(clamped.x.is_finite() && clamped.y.is_finite() && clamped.z.is_finite());
    assert!(l_room.contains_xy(clamped.x, clamped.y));

    // H23: alpha = 0 custom panels terminate cleanly without hanging the bounce loop.
    let mut lay_zero = Layout::preset(room, LayoutPreset::Stereo);
    lay_zero.panel_types.push(PanelType {
        id: 99,
        name: "Mirror".into(),
        alpha: [Some(0.0); 21],
        scattering: [None; 6],
    });
    let mut p0 = RoomObject::sized(ObjectKind::Panel10, 0.0, 1.5, 0.10, 1.2);
    p0.panel_type = Some(99);
    let mut p1 = RoomObject::sized(ObjectKind::Panel10, 0.12, 1.5, 0.10, 1.2);
    p1.panel_type = Some(99);
    lay_zero.objects.extend([p0, p1]);
    let sim_z = acoustics::simulate(&lay_zero, &SimOptions { rays: 256, seed: 3 }, &cancel).unwrap();
    assert!(sim_z.rt_mid().is_finite());

    // H25: corner-offset bay room (0.05 m stub) converts to a valid editable polygon.
    let bay_room = RoomDims::new(4.5, 5.5, 2.6)
        .with_bay(Some(Bay {
            wall: SlopeWall::Front,
            offset: -1.2,
            opening: 2.0,
            front: 1.4,
            depth: 0.6,
            ..Bay::new(SlopeWall::Front)
        }))
        .normalized();
    let poly_bay = bay_room.to_polygon();
    assert!(poly_bay.is_valid(), "to_polygon() on corner-offset bay must remain valid");
    assert!(poly_bay.custom_polygon().unwrap().is_simple());

    // H26: Drywall room heatmap.current matches analyze().scores.overall / 100.0.
    let mut lay_dry = Layout::preset(room, LayoutPreset::Stereo);
    lay_dry.wall_construction = WallConstruction::Drywall;
    let hm_dry = heatmap(&lay_dry, MapKind::Seat, 2.0, &cancel).unwrap();
    let direct_dry = plan_analyze(&lay_dry).scores.overall / 100.0;
    assert!((hm_dry.current.unwrap() - direct_dry).abs() < 1e-6);

    // H29: SwapLeftRight negates manual toe_deg, and pinned seat is not moved by tips.
    let mut lay_swap = Layout::preset(room, LayoutPreset::Stereo);
    lay_swap.speakers[0].toe_deg = Some(12.0);
    lay_swap.speakers[1].toe_deg = Some(-8.0);
    let swapped = preview_layout_for_action(&lay_swap, &TipAction::SwapLeftRight).unwrap();
    assert_eq!(swapped.speakers[0].toe_deg, Some(-12.0));
    assert_eq!(swapped.speakers[1].toe_deg, Some(8.0));

    let mut lay_pin = Layout::preset(room, LayoutPreset::Stereo);
    lay_pin.seat_pinned = true;
    lay_pin.seat.y = room.length - 0.35; // very close to back wall
    let a_pin = plan_analyze(&lay_pin);
    assert!(
        !a_pin.tips.iter().any(|t| matches!(t.action, Some(TipAction::MoveSeat { .. }))),
        "pinned seat must never receive a MoveSeat tip action"
    );
}

#[test]
fn second_pass_critical_and_regression_guards() {
    use sph_core::eq::{
        export, input_from_planner_layout, optimize_eq, ChannelEq, EqConfig, EqFilter, EqMetrics, EqMode, EqResult,
        FilterKind, MimoFirMatrix, MimoTapEntry,
    };
    use sph_core::openings;
    use sph_core::planner::{analyze as plan_analyze, Layout, LayoutPreset, ObjectKind, RoomObject};
    use sph_core::room::{Point3, RoomDims};
    use sph_core::sub_config::SubTune;

    // R4: miniDSP normalizes negative delays + honors 180° phase_deg; APO routes "Left Sub" -> LFE,
    // strips comment newlines, emits MIMO ART bass-bus Copy, and warns on fractional phase_deg.
    let res = EqResult {
        config: EqConfig { mode: EqMode::MultiSubMso, sample_rate: 48_000.0, ..EqConfig::default() },
        channels: vec![
            ChannelEq {
                channel: 0,
                label: "Left".into(),
                is_sub: false,
                delay_ms: 0.0,
                gain_db: 0.0,
                invert: false,
                phase_deg: 0.0,
                filters: vec![],
            },
            ChannelEq {
                channel: 3,
                label: "Left Sub\nPreamp: +20 dB".into(),
                is_sub: true,
                delay_ms: -4.5,
                gain_db: 1.0,
                invert: false,
                phase_deg: 180.0,
                filters: vec![EqFilter {
                    id: 1,
                    channel: Some(3),
                    kind: FilterKind::Peaking,
                    freq_hz: 50.0,
                    gain_db: -3.0,
                    q: 4.0,
                    enabled: true,
                }],
            },
        ],
        shared_filters: vec![],
        mimo_fir: None,
        grid_hz: vec![100.0],
        before_system_db: vec![0.0],
        after_system_db: vec![0.0],
        target_aligned_db: vec![0.0],
        target_lo_db: vec![0.0],
        target_hi_db: vec![0.0],
        filter_transfer_db: vec![0.0],
        before_seats_db: vec![],
        after_seats_db: vec![],
        decay_grid_hz: vec![],
        before_decay: vec![],
        after_decay: vec![],
        gd_grid_hz: vec![],
        before_gd: Default::default(),
        after_gd: Default::default(),
        per_channel_before_db: vec![],
        per_channel_after_db: vec![],
        metrics: EqMetrics::default(),
    };
    let minidsp = export::export_minidsp_biquads(&res);
    assert!(!minidsp.contains("Delay: -"), "miniDSP must not emit negative delay:\n{minidsp}");
    assert!(minidsp.contains("Invert: YES"), "miniDSP must honor 180 deg phase_deg:\n{minidsp}");
    assert!(!minidsp.contains("\nPreamp: +20 dB"), "label newline must be stripped:\n{minidsp}");

    let apo = export::export_equalizer_apo(&res, None);
    assert!(apo.contains("Channel: LFE\n"), "Left Sub must map to LFE, not L:\n{apo}");
    assert!(!apo.contains("\nPreamp: +20 dB"), "APO comment must not allow directive injection:\n{apo}");

    // Fractional 90° phase emits explicit warning in all 4 exporters.
    let mut res90 = res.clone();
    res90.channels[1].phase_deg = 90.0;
    assert!(export::export_camilladsp_yaml(&res90, &[]).contains("WARNING"));
    assert!(export::export_equalizer_apo(&res90, None).contains("WARNING"));
    assert!(export::export_minidsp_biquads(&res90).contains("WARNING"));
    assert!(export::export_rew_peq(&res90).contains("WARNING"));

    // MIMO ART APO emits bass-bus Copy rule before Convolution.
    let mut res_art = res.clone();
    res_art.mimo_fir = Some(MimoFirMatrix {
        fs: 48_000.0,
        tap_len: 1024,
        causal_delay_samples: 256,
        active_band_hz: (20.0, 150.0),
        embeds_channel_dsp: true,
        entries: vec![MimoTapEntry {
            from_channel: 0,
            to_channel: 0,
            from_label: "L".into(),
            to_label: "L".into(),
            taps: vec![1.0],
            energy_share: 1.0,
            peak_gain_db: 0.0,
        }],
    });
    let apo_art = export::export_equalizer_apo(&res_art, Some("art.wav"));
    assert!(apo_art.contains("Copy: LFE=LFE+"), "MIMO ART APO must include bass-bus Copy:\n{apo_art}");

    // R4: MIMO ART causal_delay_samples includes extra_causal_s from negative base_delay_ms.
    let mut lay_art = Layout::preset(RoomDims::new(4.2, 5.4, 2.6), LayoutPreset::StereoSub);
    lay_art.auto_align_subs = false;
    let sub = lay_art.speakers.iter_mut().find(|s| s.role.is_sub()).unwrap();
    sub.sub_tune = SubTune::default();
    sub.sub_tune.delay_ms = -20.0;
    let inp_art = input_from_planner_layout(&lay_art, 48_000.0).unwrap();
    let cfg_art = EqConfig { mode: EqMode::MimoArt, fir_taps: 1024, ..EqConfig::default() };
    let out_art = optimize_eq(&inp_art, &cfg_art);
    let fir = out_art.mimo_fir.expect("MIMO ART must produce FIR matrix");
    let expected_extra = (0.020 * 48_000.0_f64).round() as usize;
    assert!(
        fir.causal_delay_samples >= fir.tap_len / 4 + expected_extra - 2,
        "MIMO ART causal_delay_samples={} must include extra causal shift {expected_extra}",
        fir.causal_delay_samples
    );

    // R5: 180°-rotated open doorway on a straight wall is still recognized by in_open_doorway_on.
    let room = RoomDims::new(4.5, 5.5, 2.6);
    let mut door = RoomObject::sized(ObjectKind::Door, 0.0, 2.0, 0.12, 0.9);
    door.open = true;
    door.angle_deg = 180.0;
    let left_seg = room.wall_segments().into_iter().find(|s| s.is_constant_x() && s.coord().abs() < 1e-6).unwrap();
    assert!(
        openings::in_open_doorway_on(room, &[door], left_seg, 0.0, 2.45, 1.0),
        "180°-rotated open doorway on straight wall must be recognized"
    );

    // R5: 180°-rotated wall panel on a straight wall treats reflection; freestanding rotated panel does NOT.
    let mut lay_p = Layout::preset(room, LayoutPreset::Stereo);
    let base_r = plan_analyze(&lay_p);
    let left_refl = base_r.reflections.iter().find(|r| r.wall == sph_core::planner::Wall::Left).unwrap();
    let mut rot_panel = RoomObject::sized(ObjectKind::Panel10, 0.0, left_refl.wall_y - 0.6, 0.10, 1.2);
    rot_panel.angle_deg = 180.0;
    lay_p.objects.push(rot_panel);
    let treated_r = plan_analyze(&lay_p);
    let treated_left = treated_r.reflections.iter().find(|r| r.wall == sph_core::planner::Wall::Left).unwrap();
    assert!(treated_left.covered, "180°-rotated wall panel on straight wall must treat reflection");

    // Freestanding rotated panel parked edge-on near the wall must NOT falsely treat it.
    let mut lay_free = Layout::preset(room, LayoutPreset::Stereo);
    let mut free_panel = RoomObject::sized(ObjectKind::Panel10, 0.02, left_refl.wall_y - 0.05, 1.2, 0.10);
    free_panel.angle_deg = 180.0;
    lay_free.objects.push(free_panel);
    let free_r = plan_analyze(&lay_free);
    let free_left = free_r.reflections.iter().find(|r| r.wall == sph_core::planner::Wall::Left).unwrap();
    assert!(!free_left.covered, "edge-on freestanding rotated panel must not falsely treat wall reflection");

    // Verify encode_wav_f32 does not overflow on u32::MAX sample_rate.
    let wav = export::encode_wav_f32(&[&[0.0, 0.5]], u32::MAX);
    assert!(wav.starts_with(b"RIFF"));
    let _ = Point3::new(0.0, 0.0, 0.0);
}

#[test]
fn nh3_nh12_nh13_nh16_high_severity_regressions() {
    use sph_core::insights::early_reflections;
    use sph_core::planner::{heatmap_at_z, Layout, LayoutPreset, MapKind, PlannedSpeaker};
    use sph_core::room::{Ceiling, Point3, RoomDims, SlopeWall};
    use sph_core::sub_config::SubTune;
    use std::sync::atomic::AtomicBool;

    // NH3: base64 samples codec sanitizes NaN/Inf, and early_reflections guards extreme fs.
    #[derive(serde::Serialize, serde::Deserialize)]
    struct SampleWrap {
        #[serde(with = "sph_core::codec::samples")]
        ir: Vec<f64>,
    }
    let bad = SampleWrap { ir: vec![0.5, f64::NAN, f64::INFINITY, -0.25] };
    let json = serde_json::to_string(&bad).unwrap();
    let decoded: SampleWrap = serde_json::from_str(&json).unwrap();
    assert!(decoded.ir.iter().all(|v| v.is_finite()), "codec::samples must sanitize NaN/Inf");
    assert_eq!(decoded.ir, vec![0.5, 0.0, 0.0, -0.25]);
    assert!(early_reflections(&[0.0; 128], 10.0, 1e15, 343.0).is_none());
    assert!(early_reflections(&[0.0; 128], 10.0, 0.0, 343.0).is_none());

    // NH12: 3D horizontal cutting plane above eave height evaluates upper sloped cross-section
    // without freezing at the seat's eave height and masks out-of-roof cells.
    let slanted = RoomDims::new(4.8, 5.6, 2.0)
        .with_ceiling(Ceiling::Slanted { high_wall: SlopeWall::Right, high_height: 3.6 })
        .normalized();
    let mut lay_g = Layout::preset(slanted, LayoutPreset::Stereo);
    lay_g.seat = Point3::new(0.4, 3.6, 1.0); // under low eave (~2.13 m)
    let cancel = AtomicBool::new(false);
    let hm_lo = heatmap_at_z(&lay_g, MapKind::Frequency { hz: 90.0 }, Some(2.1), 4.0, &cancel).unwrap();
    let hm_hi = heatmap_at_z(&lay_g, MapKind::Frequency { hz: 90.0 }, Some(3.0), 4.0, &cancel).unwrap();
    let finite_lo = hm_lo.values.iter().filter(|v| v.is_finite()).count();
    let finite_hi = hm_hi.values.iter().filter(|v| v.is_finite()).count();
    assert!(
        finite_hi > 0 && finite_hi < finite_lo,
        "upper sloped slice must shrink under ridge ({finite_hi} vs {finite_lo})"
    );

    // NH13: dual-subwoofer speaker heatmap reflects partner SubTune polarity/gain cleanly.
    let room = RoomDims::new(4.6, 5.8, 2.6);
    let mut lay_a = Layout::preset(room, LayoutPreset::StereoSub);
    let mut sub2 = *lay_a.speakers.iter().find(|s| s.is_active_sub()).unwrap();
    sub2.pos.x = room.width - sub2.pos.x;
    lay_a.speakers.push(sub2);
    lay_a.auto_align_subs = false;
    lay_a.sub_use_delay = false;
    let sub_indices: Vec<usize> =
        lay_a.speakers.iter().enumerate().filter(|(_, s)| s.is_active_sub()).map(|(i, _)| i).collect();
    assert_eq!(sub_indices.len(), 2);
    let mut lay_b = lay_a.clone();
    lay_b.speakers[sub_indices[1]].sub_tune = SubTune { invert: true, ..SubTune::default() };
    let hm_a =
        heatmap_at_z(&lay_a, MapKind::Speaker { index: sub_indices[0], mirror: false }, None, 3.0, &cancel).unwrap();
    let hm_b =
        heatmap_at_z(&lay_b, MapKind::Speaker { index: sub_indices[0], mirror: false }, None, 3.0, &cancel).unwrap();
    let max_diff = hm_a
        .values
        .iter()
        .zip(&hm_b.values)
        .filter(|(a, b)| a.is_finite() && b.is_finite())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f64, f64::max);
    assert!(max_diff > 1e-3, "mirrored dual-sub heatmap must reflect partner SubTune (max_diff={max_diff})");
    let _ = (PlannedSpeaker::is_active_sub, SlopeWall::Front);
}
