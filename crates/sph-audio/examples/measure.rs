//! Headless measurement from the terminal — handy for checking hardware without the UI.
//!
//! ```text
//! cargo run -p sph-audio --release --example measure -- --list
//! cargo run -p sph-audio --release --example measure                       # demo devices
//! cargo run -p sph-audio --release --example measure -- --input "<id>" --output "<id>" --channels 0,1
//! ```
//!
//! Device ids are printed by `--list` (they look like `wasapi:{...}` or `pulseaudio:alsa_input...`).

use sph_audio::{list_devices, output_format, play_and_record, DEMO_ID};
use sph_core::analysis::{analyze, AnalysisSettings};
use sph_core::insights::{build_report, ReportOptions};
use sph_core::plan::{MeasurementPlan, PlanSettings};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--list") {
        for (title, input) in [("Inputs", true), ("Outputs", false)] {
            println!("{title}:");
            for d in list_devices(input) {
                println!("  {}\n      id: {}", d.display_name(), d.id);
            }
        }
        return;
    }
    let input = get("--input").unwrap_or_else(|| DEMO_ID.to_string());
    let output = get("--output").unwrap_or_else(|| DEMO_ID.to_string());
    let channels: Vec<usize> = get("--channels")
        .map(|s| s.split(',').filter_map(|c| c.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![0, 1]);
    let level: f64 = get("--level").and_then(|s| s.parse().ok()).unwrap_or(-15.0);

    let format = output_format(&output).unwrap_or_else(|e| panic!("output device: {e}"));
    println!(
        "Output: {} Hz, {} ch. Measuring channels {:?} at {level} dBFS…",
        format.sample_rate, format.channels, channels
    );
    let plan =
        MeasurementPlan::new(format.sample_rate, &channels, &PlanSettings { level_dbfs: level, ..Default::default() })
            .expect("plan");
    let cancel = AtomicBool::new(false);
    let mut last = -1i32;
    let mut progress = |p: f32| {
        let pct = (p * 10.0) as i32;
        if pct != last {
            last = pct;
            eprint!("{}% ", pct * 10);
        }
    };
    let cap = play_and_record(&input, &output, Arc::new(plan.program()), &mut progress, &cancel)
        .unwrap_or_else(|e| panic!("audio: {e}"));
    eprintln!();
    println!(
        "Recorded {:.1} s at {} Hz (xruns: {}, overflow: {})",
        cap.samples.len() as f64 / cap.input_rate,
        cap.input_rate,
        cap.xruns,
        cap.overflowed
    );
    // Per-second input level: shows at a glance whether the sweeps reached the microphone.
    let sec = cap.input_rate as usize;
    let levels: Vec<String> = cap
        .samples
        .chunks(sec)
        .map(|c| {
            let rms = (c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / c.len().max(1) as f64).sqrt();
            format!("{:.0}", sph_core::lin_to_db(rms))
        })
        .collect();
    println!("Input RMS per second (dBFS): {}", levels.join(" "));
    let m = analyze(&cap.samples, cap.input_rate, &plan, &AnalysisSettings::default())
        .unwrap_or_else(|e| panic!("analysis: {e}"));
    let r = build_report(&m, None, &ReportOptions { channel_count: format.channels as usize, ..Default::default() });
    println!(
        "Clock drift {:+.1} ppm · latency {:.1} ms · repeatability {:.2} dB",
        r.clock_drift_ppm,
        r.latency_ms,
        r.repeatability_db.unwrap_or(f64::NAN),
    );
    for s in &r.speakers {
        println!(
            "  {:<14} score {:4.0}  delay {:+7.3} ms ({:+6.1} cm)  level {:+5.1} dB  bass ±{:.1} dB  SNR {:.0} dB",
            s.label,
            s.score.total,
            s.delay_ms,
            s.delay_ms / 1000.0 * sph_core::SPEED_OF_SOUND * 100.0,
            s.level_db,
            s.bass_rough_db,
            s.snr_db
        );
        for n in &s.notes {
            println!("      - {}", n.text);
        }
    }
    for p in &r.pairs {
        for n in &p.notes {
            println!("  {}: {n}", p.name);
        }
    }
    for n in &r.chain_notes {
        println!("  chain: {n}");
    }
    let take = sph_core::assess::TakeInput { measurement: &m, report: &r, calibration: None, point: 0 };
    let a = sph_core::assess::assess(&[take], &sph_core::assess::AssessOptions::default());
    println!("  Placement score {:.0}/100", a.score);
    for c in &a.components {
        println!(
            "    {:<18} {:>5} {}",
            c.kind.label(),
            c.value.map_or("—".into(), |v| format!("{:.0}", v * 100.0)),
            c.detail
        );
    }
    for w in &r.warnings {
        println!("  ! {w}");
    }
}
