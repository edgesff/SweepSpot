//! Stereo 2.1 support: subwoofers fed automatically from a 2-channel stereo output.
//!
//! Many home and desktop 2.1 setups (subwoofers with stereo line-in or speaker-level inputs and
//! built-in crossovers, 2.1 integrated amplifiers, or AVRs fed 2.0 stereo PCM with bass
//! management) expose only two output channels (`Left`, `Right`) to the computer.
//!
//! Two complementary mechanisms handle this cleanly:
//! 1. **Shared-subwoofer detection ([`detect_shared_sub`])**: when both `Left` and `Right` feed
//!    the same mono subwoofer below the crossover, their complex transfer functions are nearly
//!    identical in both amplitude and phase in the deep bass (`|L − R|² ≪ |L + R|²`) while
//!    diverging above the crossover where the two main speakers radiate from separate positions.
//!    Even in single-pass ([`StereoSubKind::Combined`]) mode, linear superposition guarantees
//!    `M_L + M_R = H_L + H_R + (α_L + α_R) H_sub`, so the coherent sum scored by [`crate::assess`]
//!    matches what the listener hears on mono bass.
//! 2. **Two-pass coherent extraction ([`extract_stereo_sub`])**: when the user can turn the
//!    subwoofer off/down for a mains-only pass (Pass 1) and back on for a full pass (Pass 2),
//!    high-frequency cross-correlation (`500 Hz–8 kHz`, unaffected by the sub) locks both passes
//!    onto the same sub-sample time axis and verifies that neither the microphone nor the mains
//!    moved. Complex subtraction `(M_L − H_L) + (M_R − H_R)` then recovers the subwoofer's exact
//!    effective response `(α_L + α_R) H_sub` as a virtual `Role::Sub` capture — unlocking
//!    separate curves, phase/polarity/level alignment and the room bass map.

use crate::analysis::{Measurement, SpeakerCapture};
use crate::fft::{irfft, rfft};
use crate::insights::{bass_grid, correlation};
use crate::lin_to_db;
use crate::response::{log_grid, Spectrum};
use crate::sum::{median, smooth_band_db, MemberCfg, Prepared};
use crate::timing::{abs_argmax, parabolic_offset, refine_first_arrival};
use crate::window::{fade_in, fade_out, tukey};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// How a subwoofer fed automatically from a stereo (2-channel) output is handled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StereoSubKind {
    /// Normal channel-per-speaker setup (plain stereo or discrete subwoofer channel).
    #[default]
    None,
    /// Single-pass stereo 2.1: the sub stays on during L/R sweeps. The coherent L+R sum matches
    /// mono bass by superposition, while diagnostics and linking account for the shared sub.
    Combined,
    /// Two-pass stereo 2.1: Pass 1 measures mains only (sub off/down), Pass 2 measures mains +
    /// sub on; complex subtraction extracts the subwoofer as a virtual `Role::Sub` channel.
    Separated,
}

impl StereoSubKind {
    pub fn index(self) -> i32 {
        match self {
            StereoSubKind::None => 0,
            StereoSubKind::Combined => 1,
            StereoSubKind::Separated => 2,
        }
    }

    pub fn from_index(i: i32) -> Self {
        match i {
            1 => StereoSubKind::Combined,
            2 => StereoSubKind::Separated,
            _ => StereoSubKind::None,
        }
    }

    pub fn is_active(self) -> bool {
        self != StereoSubKind::None
    }
}

/// Result of checking a stereo L/R measurement for a shared mono subwoofer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharedSubDetection {
    /// True when L and R collapse to a single common-mode bass source below crossover while
    /// radiating as separate speakers above it.
    pub detected: bool,
    /// Differential-to-sum power ratio `10 log10(|L − R|² / |L + R|²)` in 28–62 Hz, dB.
    /// Very negative (e.g. −20 dB) means L and R are nearly identical in amplitude and phase.
    pub common_mode_db: f64,
    /// Same ratio in 160–400 Hz, dB (near 0 dB for two separate main speakers).
    pub upper_diff_db: f64,
    /// Detrended 1/6-octave magnitude correlation between L and R in 25–65 Hz.
    pub deep_corr: f64,
    /// Rough estimate of the hardware crossover frequency (Hz), when `detected` is true.
    pub estimated_crossover_hz: Option<f64>,
}

/// Detect whether `left_ch` and `right_ch` in a stereo measurement share a mono subwoofer.
pub fn detect_shared_sub(m: &Measurement, left_ch: usize, right_ch: usize) -> Option<SharedSubDetection> {
    let p = Prepared::new(m, &[left_ch, right_ch])?;
    let df = p.df();
    let sum = p.combine(&[MemberCfg::default(), MemberCfg::default()]);
    let diff = p.combine(&[MemberCfg::default(), MemberCfg { invert: true, ..Default::default() }]);

    let band_power = |spec: &[Complex64], f_lo: f64, f_hi: f64| -> f64 {
        let (lo, hi) = p.bin_range(f_lo, f_hi);
        let n = (hi - lo + 1).max(1) as f64;
        spec[lo..=hi].iter().map(|v| v.norm_sqr()).sum::<f64>() / n
    };
    let ratio_db = |f_lo: f64, f_hi: f64| -> f64 {
        let ps = band_power(&sum, f_lo, f_hi);
        let pd = band_power(&diff, f_lo, f_hi);
        10.0 * (pd / ps.max(1e-30)).max(1e-6).log10()
    };

    // Use 25–46 Hz for the deep-bass common-mode check: when a single channel is swept into a
    // stereo-summing sub (gain 0.5 per channel), the single-channel crossover sits ~1/4 octave
    // below the stereo crossover, so 25–46 Hz remains sub-dominated even for a 50–60 Hz crossover.
    let common_mode_db = ratio_db(25.0, 46.0);
    let upper_diff_db = ratio_db(160.0, 400.0);

    // Check that deep bass actually has energy relative to the midrange (avoid triggering on
    // subsonic noise when tiny speakers roll off early).
    let mid_l = {
        let l = m.capture(left_ch)?;
        let sp = Spectrum::from_ir(&l.ir, m.fs, 32_768);
        let g = log_grid(300.0, 3_000.0, 24);
        let db = sp.smoothed_db(&g, 3.0, None);
        db.iter().sum::<f64>() / db.len().max(1) as f64
    };
    let mid_r = {
        let r = m.capture(right_ch)?;
        let sp = Spectrum::from_ir(&r.ir, m.fs, 32_768);
        let g = log_grid(300.0, 3_000.0, 24);
        let db = sp.smoothed_db(&g, 3.0, None);
        db.iter().sum::<f64>() / db.len().max(1) as f64
    };
    // `sum` adds L + R coherently (+6 dB for identical mono bass), while `mid_avg` is one speaker.
    let mid_ref_db = 0.5 * (mid_l + mid_r) + 6.0;
    let deep_spec = Spectrum::from_power(sum.iter().map(|v| v.norm_sqr()).collect(), df);
    let deep_grid = log_grid(28.0, 50.0, 12);
    let deep_vals = deep_spec.smoothed_db(&deep_grid, 3.0, None);
    let deep_level_db = deep_vals.iter().sum::<f64>() / deep_vals.len().max(1) as f64;
    let deep_rel_db = deep_level_db - mid_ref_db;

    // Detrended 1/6-octave magnitude correlation in 25–48 Hz.
    let deep_corr = {
        let l = m.capture(left_ch)?;
        let r = m.capture(right_ch)?;
        let g = log_grid(25.0, 48.0, 20);
        let yl = Spectrum::from_ir(&l.ir, m.fs, 32_768).smoothed_db(&g, 6.0, None);
        let yr = Spectrum::from_ir(&r.ir, m.fs, 32_768).smoothed_db(&g, 6.0, None);
        correlation(&detrend_log(&g, &yl), &detrend_log(&g, &yr))
    };

    // Conservative high-precision detection: a shared mono subwoofer produces near-identical
    // complex L and R responses in 25–46 Hz (< −34 dB differential power, r ≥ 0.999) while L and
    // R diverge strongly as separate physical speakers above the crossover (≥ 18 dB jump).
    // Even in a near-symmetric 2.0 room on the centerline, two physical mains rarely stay below
    // −33 dB common-mode while jumping ≥ 18 dB in the upper band.
    let detected = common_mode_db <= -34.0
        && upper_diff_db >= -8.0
        && (upper_diff_db - common_mode_db) >= 18.0
        && deep_corr >= 0.9985
        && deep_rel_db >= -14.0;

    let estimated_crossover_hz = detected.then(|| {
        let (lo, hi) = p.bin_range(30.0, 260.0);
        let sum_pw: Vec<f64> = sum[lo..=hi].iter().map(|v| v.norm_sqr()).collect();
        let diff_pw: Vec<f64> = diff[lo..=hi].iter().map(|v| v.norm_sqr()).collect();
        let g = log_grid(40.0, 180.0, 48);
        let s_db = smooth_band_db(&sum_pw, lo, df, &g, 3.0);
        let d_db = smooth_band_db(&diff_pw, lo, df, &g, 3.0);
        // Adapt to the room's own upper-band L/R asymmetry: find where differential energy rises
        // within 10 dB of the upper-band level (capped at −12 dB).
        let thr = (upper_diff_db - 10.0).min(-12.0).max(common_mode_db + 6.0);
        let fc =
            g.iter().zip(d_db.iter().zip(&s_db)).find(|(_, (d, s))| *d - *s >= thr).map_or(80.0, |(f, _)| *f * 1.15);
        ((fc.clamp(45.0, 160.0) / 5.0).round() * 5.0).clamp(45.0, 160.0)
    });

    Some(SharedSubDetection { detected, common_mode_db, upper_diff_db, deep_corr, estimated_crossover_hz })
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SeparateSubError {
    #[error("missing channel {0} in one of the two passes")]
    MissingChannel(usize),
    #[error("the two passes were recorded at different sample rates")]
    SampleRateMismatch,
    #[error(
        "the main speakers or microphone changed between Pass 1 and Pass 2 (500 Hz–8 kHz: \
         ±{rms_db:.1} dB shape, {level_diff_db:+.1} dB level). Keep the microphone, speakers \
         and amplifier volume untouched while switching only the subwoofer."
    )]
    MainsChanged { rms_db: f64, level_diff_db: f64 },
    #[error(
        "no subwoofer difference was heard between Pass 1 and Pass 2. Make sure the subwoofer \
         is turned off or turned all the way down for Step 1, and back on at normal listening \
         level for Step 2."
    )]
    NoSubDetected,
}

/// Output of [`extract_stereo_sub`].
#[derive(Clone, Debug)]
pub struct SeparateSubResult {
    /// Combined measurement: the mains from Pass 1 plus the coherently extracted subwoofer at
    /// `sub_ch`, all on Pass 1's exact drift-corrected time axis.
    pub measurement: Measurement,
    /// Estimated hardware crossover frequency, Hz (clamped to 50–150 Hz).
    pub estimated_crossover_hz: f64,
    /// Sub-sample alignment shift applied to Pass 2 to lock it to Pass 1, ms.
    pub alignment_shift_ms: f64,
    /// Worst 500 Hz–8 kHz shape difference between Pass 1 and Pass 2 across L and R, dB RMS.
    pub hf_match_rms_db: f64,
    /// Worst 500 Hz–8 kHz level difference (Pass 2 − Pass 1) across L and R, dB.
    pub hf_level_diff_db: f64,
    /// Peak-to-noise ratio of the extracted subwoofer impulse response, dB.
    pub sub_snr_db: f64,
    /// Non-fatal cautions (e.g. mild HF drift between passes).
    pub warnings: Vec<String>,
}

/// Margin before/after captures on the common subtraction FFT grid, s.
const SUBTRACT_MARGIN_S: f64 = 0.05;
/// IR window kept around the extracted subwoofer arrival (matches `AnalysisSettings::default`).
const SUB_IR_PRE_S: f64 = 0.030;
const SUB_IR_POST_S: f64 = 0.500;
/// Sub-band upper rejection cutoff for coherent subtraction, Hz.
/// Zero-phase 8th-order filter: <0.02 dB error at 150 Hz, 0° phase shift, >30 dB rejection at 500 Hz.
const SUB_CLEAN_LP_HZ: f64 = 320.0;

/// Extract a stereo-fed subwoofer's coherent impulse response from a mains-only pass (`mains_only`,
/// sub muted/off) and a full 2.1 pass (`full_21`, sub on).
///
/// The returned `Measurement` keeps Pass 1's clean mains captures and appends the extracted
/// subwoofer capture as channel `sub_ch` on the exact same common time axis (`start_s`), scaled
/// so `H_L + H_R + H_sub_extracted` equals the true mono-bass sum `M_L + M_R` regardless of the
/// hardware mixer's L+R summing gain (`0.5`, `1.0`, or even single-channel feed).
pub fn extract_stereo_sub(
    mains_only: &Measurement,
    full_21: &Measurement,
    left_ch: usize,
    right_ch: usize,
    sub_ch: usize,
) -> Result<SeparateSubResult, SeparateSubError> {
    if (mains_only.fs - full_21.fs).abs() > 1.0 {
        return Err(SeparateSubError::SampleRateMismatch);
    }
    let fs = mains_only.fs;
    let la = mains_only.capture(left_ch).ok_or(SeparateSubError::MissingChannel(left_ch))?;
    let ra = mains_only.capture(right_ch).ok_or(SeparateSubError::MissingChannel(right_ch))?;
    let lb = full_21.capture(left_ch).ok_or(SeparateSubError::MissingChannel(left_ch))?;
    let rb = full_21.capture(right_ch).ok_or(SeparateSubError::MissingChannel(right_ch))?;

    // 1. Verify mains and microphone did not move (nor volume change) in 500 Hz–8 kHz.
    let hf_grid = log_grid(500.0, 8_000.0, 96);
    let hf_compare = |a: &SpeakerCapture, b: &SpeakerCapture| -> (f64, f64) {
        let ya = Spectrum::from_ir(&a.ir, fs, 32_768).smoothed_db(&hf_grid, 6.0, None);
        let yb = Spectrum::from_ir(&b.ir, fs, 32_768).smoothed_db(&hf_grid, 6.0, None);
        let d: Vec<f64> = yb.iter().zip(&ya).map(|(b, a)| b - a).collect();
        let lvl = d.iter().sum::<f64>() / d.len().max(1) as f64;
        let rms = (d.iter().map(|x| (x - lvl).powi(2)).sum::<f64>() / d.len().max(1) as f64).sqrt();
        (rms, lvl)
    };
    let (rms_l, lvl_l) = hf_compare(la, lb);
    let (rms_r, lvl_r) = hf_compare(ra, rb);
    let hf_match_rms_db = rms_l.max(rms_r);
    let hf_level_diff_db = if lvl_l.abs() >= lvl_r.abs() { lvl_l } else { lvl_r };
    if hf_match_rms_db > 2.0 || hf_level_diff_db.abs() > 1.5 {
        return Err(SeparateSubError::MainsChanged { rms_db: hf_match_rms_db, level_diff_db: hf_level_diff_db });
    }
    let mut warnings = Vec::new();
    if hf_match_rms_db > 1.0 || hf_level_diff_db.abs() > 0.7 {
        warnings.push(format!(
            "Slight difference in the main speakers between Pass 1 and Pass 2 (±{hf_match_rms_db:.1} dB, \
             {hf_level_diff_db:+.1} dB above 500 Hz); subwoofer extraction may be slightly less precise."
        ));
    }

    // 2. Common FFT grid covering all four captures with margin.
    let all = [la, ra, lb, rb];
    let t0 = all.iter().map(|c| c.start_s).fold(f64::INFINITY, f64::min) - SUBTRACT_MARGIN_S;
    let t1 =
        all.iter().map(|c| c.start_s + c.ir.len() as f64 / fs).fold(f64::NEG_INFINITY, f64::max) + SUBTRACT_MARGIN_S;
    let n = (((t1 - t0) * fs).ceil() as usize + 16).next_power_of_two().max(32_768);
    let df = fs / n as f64;

    let place = |cap: &SpeakerCapture, extra_shift_s: f64| -> Vec<Complex64> {
        let mut x = rfft(&cap.ir, n);
        let shift = cap.start_s + extra_shift_s - t0;
        for (k, v) in x.iter_mut().enumerate() {
            *v *= Complex64::from_polar(1.0, -2.0 * PI * k as f64 * df * shift);
        }
        x
    };

    // 3. Sub-sample time alignment of Pass 2 onto Pass 1 using >500 Hz cross-correlation on the
    //    reference speaker (or Left if ref is neither L nor R).
    let (ref_a, ref_b) = if mains_only.reference_channel == right_ch { (ra, rb) } else { (la, lb) };
    let spec_ref_a = place(ref_a, 0.0);
    let spec_ref_b = place(ref_b, 0.0);
    let tau_s = hf_time_offset_s(&spec_ref_a, &spec_ref_b, fs, n);

    // 4. Coherent complex subtraction on the aligned common axis:
    //    H_sub_eff = (M_L − H_L) + (M_R − H_R) = (α_L + α_R) H_sub.
    let spec_la = place(la, 0.0);
    let spec_ra = place(ra, 0.0);
    let spec_lb = place(lb, -tau_s);
    let spec_rb = place(rb, -tau_s);

    let mut sub_spec = vec![Complex64::new(0.0, 0.0); n / 2 + 1];
    for k in 1..sub_spec.len() {
        let f = k as f64 * df;
        let hp = 1.0 / (1.0 + (8.0 / f).powi(4));
        let lp = 1.0 / (1.0 + (f / SUB_CLEAN_LP_HZ).powi(8));
        let diff_sum = (spec_lb[k] - spec_la[k]) + (spec_rb[k] - spec_ra[k]);
        sub_spec[k] = diff_sum * (hp * lp);
    }
    let sub_ir_full = irfft(sub_spec.clone(), n);

    // 5. Locate the subwoofer arrival around t = 0 (same −45/+60 ms window as `analysis.rs`).
    let zero_idx = (-t0 * fs).round().clamp(0.0, (n - 1) as f64) as usize;
    let search_lo = zero_idx.saturating_sub((0.045 * fs) as usize);
    let search_hi = (zero_idx + (0.060 * fs) as usize).min(n);
    let approx = abs_argmax(&sub_ir_full, search_lo, search_hi).ok_or(SeparateSubError::NoSubDetected)?;
    let hw = (0.025 * fs) as usize;
    let arr = refine_first_arrival(&sub_ir_full, approx, hw, 8, fs);

    // Robust noise floor from quiet region well away from the sub impulse.
    let noise = sub_noise_floor(&sub_ir_full, arr.position, fs);
    let sub_snr_db = lin_to_db(arr.amplitude / noise.max(1e-300));

    // Also check in-band bass energy (25–120 Hz) relative to the mains' midrange (300–3000 Hz).
    let sub_bass_p = band_mean_power(&sub_spec, df, 25.0, 120.0);
    let mains_mid_p =
        0.5 * (band_mean_power(&spec_la, df, 300.0, 3_000.0) + band_mean_power(&spec_ra, df, 300.0, 3_000.0));
    let sub_rel_db = 10.0 * (sub_bass_p / mains_mid_p.max(1e-30)).max(1e-12).log10();

    if arr.amplitude <= 1e-12 || sub_snr_db < 12.0 || sub_rel_db < -35.0 {
        return Err(SeparateSubError::NoSubDetected);
    }

    // Slice the extracted IR across the full active support of the input captures without
    // double-applying `window_ir`'s 30% fade-out (the source captures were already windowed
    // smoothly to zero by `analysis.rs`). Only tiny boundary fades keep the cut clean.
    let active_start_s = all.iter().map(|c| c.start_s).fold(f64::INFINITY, f64::min) - 0.005;
    let active_end_s = all.iter().map(|c| c.start_s + c.ir.len() as f64 / fs).fold(f64::NEG_INFINITY, f64::max) + 0.005;
    let slice_start = (((active_start_s - t0) * fs).floor().max(0.0) as usize)
        .min((arr.position - SUB_IR_PRE_S * fs).max(0.0) as usize);
    let slice_end = (((active_end_s - t0) * fs).ceil() as usize)
        .max((arr.position + SUB_IR_POST_S * fs).ceil() as usize)
        .min(sub_ir_full.len());
    let mut sub_ir = sub_ir_full[slice_start..slice_end].to_vec();
    let fi = ((0.005 * fs) as usize).min(sub_ir.len() / 8);
    let fo = ((0.010 * fs) as usize).min(sub_ir.len() / 8);
    fade_in(&mut sub_ir, fi);
    fade_out(&mut sub_ir, fo);
    let peak_in_ir = arr.position - slice_start as f64;
    let delay_s = t0 + arr.position / fs;
    let start_s = t0 + slice_start as f64 / fs;
    let sub_capture = SpeakerCapture {
        channel: sub_ch,
        ir: sub_ir,
        peak_in_ir,
        delay_s,
        start_s,
        peak_amplitude: arr.amplitude,
        snr_db: sub_snr_db,
    };

    // 6. Estimate hardware crossover frequency from the extracted sub vs mains sum.
    let estimated_crossover_hz = estimate_hardware_crossover_hz(&sub_capture, la, ra, fs);

    // 7. Assemble combined 3-channel Measurement on Pass 1's axis.
    let mut speakers: Vec<SpeakerCapture> =
        mains_only.speakers.iter().filter(|c| c.channel != sub_ch).cloned().collect();
    speakers.push(sub_capture);

    let repeatability_db = match (mains_only.repeatability_db, full_21.repeatability_db) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let measurement = Measurement {
        fs,
        input_rate: mains_only.input_rate,
        reference_channel: mains_only.reference_channel,
        speakers,
        reference_last: mains_only.reference_last.clone(),
        probes: mains_only.probes.clone(),
        thd: mains_only.thd.clone(),
        clock_drift_ppm: mains_only.clock_drift_ppm,
        latency_s: mains_only.latency_s,
        repeatability_db,
        input_peak_dbfs: mains_only.input_peak_dbfs.max(full_21.input_peak_dbfs),
    };

    Ok(SeparateSubResult {
        measurement,
        estimated_crossover_hz,
        alignment_shift_ms: tau_s * 1000.0,
        hf_match_rms_db,
        hf_level_diff_db,
        sub_snr_db,
        warnings,
    })
}

/// Convert a subwoofer delay recommendation (ms) into equivalent phase shift (degrees) at `fc_hz`.
/// Positive delay = retarding phase by `360 · fc · delay_ms / 1000` degrees.
pub fn phase_deg_at_hz(delay_ms: f64, fc_hz: f64) -> f64 {
    delay_ms * 1e-3 * fc_hz * 360.0
}

/// Sub-sample time offset `τ` (s) such that `B(t) ≈ A(t − τ)` in 500 Hz–8 kHz.
fn hf_time_offset_s(spec_a: &[Complex64], spec_b: &[Complex64], fs: f64, n: usize) -> f64 {
    let df = fs / n as f64;
    let mut x = vec![Complex64::new(0.0, 0.0); spec_a.len()];
    for k in 1..spec_a.len() {
        let f = k as f64 * df;
        let hp = 1.0 / (1.0 + (500.0 / f).powi(8));
        let lp = 1.0 / (1.0 + (f / 8_000.0).powi(8));
        let w = hp * lp;
        x[k] = spec_a[k].conj() * spec_b[k] * (w * w);
    }
    let xcorr = irfft(x, n);
    let max_lag = ((0.015 * fs).round() as usize).min(n / 4);
    let mut best_lag: isize = 0;
    let mut best_val = f64::NEG_INFINITY;
    for lag in -(max_lag as isize)..=(max_lag as isize) {
        let idx = lag.rem_euclid(n as isize) as usize;
        if xcorr[idx] > best_val {
            best_val = xcorr[idx];
            best_lag = lag;
        }
    }
    // 8× band-limited upsampling around `best_lag` + parabolic interpolation.
    const HALF: usize = 64;
    const UP: usize = 8;
    let seg_len = 2 * HALF;
    let mut seg = vec![0.0; seg_len];
    for (i, dst) in seg.iter_mut().enumerate() {
        let lag = best_lag + i as isize - HALF as isize;
        *dst = xcorr[lag.rem_euclid(n as isize) as usize];
    }
    tukey(&mut seg, 0.25);
    let s = rfft(&seg, seg_len);
    let mut pad = vec![Complex64::new(0.0, 0.0); (seg_len * UP) / 2 + 1];
    pad[..s.len()].copy_from_slice(&s);
    let up = irfft(pad, seg_len * UP);
    let center = HALF * UP;
    let lo = center.saturating_sub(3 * UP);
    let hi = (center + 3 * UP + 1).min(up.len());
    let (j, _) = (lo..hi).map(|i| (i, up[i])).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((center, 0.0));
    let delta = if j > 0 && j + 1 < up.len() { parabolic_offset(up[j - 1], up[j], up[j + 1]) } else { 0.0 };
    let frac = (j as f64 + delta) / UP as f64 - HALF as f64;
    (best_lag as f64 + frac) / fs
}

/// Robust noise estimate (MAD × 1.4826) from the quiet region of `ir` outside `[arr − 40 ms, arr + 550 ms]`.
fn sub_noise_floor(ir: &[f64], arr_pos: f64, fs: f64) -> f64 {
    let n = ir.len();
    let skip_lo = (arr_pos - 0.04 * fs).max(0.0) as usize;
    let skip_hi = (arr_pos + 0.55 * fs).min(n as f64) as usize;
    let mut abs_vals: Vec<f64> = Vec::new();
    let edge = (0.01 * fs) as usize;
    if skip_lo > edge + 64 {
        abs_vals.extend(ir[edge..skip_lo].iter().step_by(4).map(|v| v.abs()));
    }
    if skip_hi + edge + 64 < n {
        abs_vals.extend(ir[skip_hi..n - edge].iter().step_by(4).map(|v| v.abs()));
    }
    if abs_vals.len() < 16 {
        // Fallback: whole buffer MAD.
        abs_vals = ir.iter().step_by(8).map(|v| v.abs()).collect();
    }
    median(abs_vals) * 1.4826
}

fn band_mean_power(spec: &[Complex64], df: f64, f_lo: f64, f_hi: f64) -> f64 {
    let lo = ((f_lo / df).floor() as usize).max(1);
    let hi = ((f_hi / df).ceil() as usize).min(spec.len().saturating_sub(1)).max(lo);
    spec[lo..=hi].iter().map(|v| v.norm_sqr()).sum::<f64>() / (hi - lo + 1) as f64
}

fn detrend_log(freqs: &[f64], y: &[f64]) -> Vec<f64> {
    let n = freqs.len().min(y.len());
    if n < 3 {
        return Vec::new();
    }
    let xs: Vec<f64> = freqs[..n].iter().map(|f| f.log2()).collect();
    let mx = xs.iter().sum::<f64>() / n as f64;
    let my = y[..n].iter().sum::<f64>() / n as f64;
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let sxy: f64 = xs.iter().zip(y).map(|(x, y)| (x - mx) * (y - my)).sum();
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    let a = my - b * mx;
    xs.iter().zip(y).map(|(x, y)| y - (a + b * x)).collect()
}

/// Estimate the hardware crossover frequency (Hz) from the extracted subwoofer and mains-only
/// captures, rounded to the nearest 5 Hz and clamped to 50–150 Hz.
fn estimate_hardware_crossover_hz(sub: &SpeakerCapture, la: &SpeakerCapture, ra: &SpeakerCapture, fs: f64) -> f64 {
    let g = bass_grid();
    let sub_db = Spectrum::from_ir(&sub.ir, fs, 32_768).smoothed_db(&g, 3.0, None);

    // 1. Sub's upper −6 dB roll-off scanning up from 50 Hz relative to its 35–75 Hz median.
    let ref_vals: Vec<f64> =
        g.iter().zip(&sub_db).filter(|(f, _)| (35.0..=75.0).contains(*f)).map(|(_, y)| *y).collect();
    let sub_ref = median(ref_vals);
    let thr = sub_ref - 6.0;
    let upper_6db = g.iter().zip(&sub_db).find(|(f, y)| **f >= 50.0 && **f <= 200.0 && **y < thr).map(|(f, _)| *f);

    // 2. Also check where sub drops below the mains' average curve (when mains are high-passed,
    //    their curves cross right at the crossover frequency!).
    let l_db = Spectrum::from_ir(&la.ir, fs, 32_768).smoothed_db(&g, 3.0, None);
    let r_db = Spectrum::from_ir(&ra.ir, fs, 32_768).smoothed_db(&g, 3.0, None);
    // Mains mono coherent-ish level (+3 dB power sum of L and R is close enough at crossover).
    let mains_db: Vec<f64> = l_db
        .iter()
        .zip(&r_db)
        .map(|(a, b)| 10.0 * (10f64.powf(a / 10.0) + 10f64.powf(b / 10.0)).max(1e-30).log10() + 3.0)
        .collect();
    let crossing = (1..g.len()).find_map(|i| {
        if g[i] >= 45.0 && g[i] <= 180.0 && sub_db[i - 1] >= mains_db[i - 1] && sub_db[i] < mains_db[i] {
            Some(g[i])
        } else {
            None
        }
    });

    let raw = match (crossing, upper_6db) {
        (Some(c), Some(u)) if (c - u).abs() <= 30.0 => 0.5 * (c + u),
        (Some(c), _) => c,
        (None, Some(u)) => u,
        (None, None) => 80.0,
    };
    ((raw.clamp(50.0, 150.0) / 5.0).round() * 5.0).clamp(50.0, 150.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{analyze, AnalysisSettings};
    use crate::plan::{MeasurementPlan, PlanSettings};
    use crate::preference::TargetCurve;
    use crate::room::Point3;
    use crate::sim::{simulate_recording, SimRoom};
    use crate::sum::{align_subs, Xover};

    fn run_stereo(room: &SimRoom) -> Measurement {
        let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
        let rec = simulate_recording(&plan.program(), room);
        analyze(&rec, room.input_rate, &plan, &AnalysisSettings::default()).unwrap()
    }

    #[test]
    fn detects_shared_sub_and_rejects_normal_and_symmetric_stereo() {
        // Stereo-fed 2.1 across crossover frequencies (including realistic noisy rooms) must be detected.
        for fc in [60.0, 80.0, 100.0, 120.0] {
            let mut room = SimRoom::stereo_shared_sub(17);
            room.shared_sub.as_mut().unwrap().crossover_hz = fc;
            room.noise_dbfs = -60.0;
            let m = run_stereo(&room);
            let det = detect_shared_sub(&m, 0, 1).expect("detection result");
            assert!(det.detected, "fc={fc}: expected shared sub detection, got {det:?}");
            let est = det.estimated_crossover_hz.unwrap();
            assert!((est - fc).abs() <= 35.0, "fc={fc}: estimated crossover {est} too far ({det:?})");
        }

        // Plain stereo 2.0 across multiple random rooms must NOT false-positive.
        for seed in 1..=12 {
            let room = SimRoom::typical(2, seed);
            let m = run_stereo(&room);
            let det = detect_shared_sub(&m, 0, 1).expect("detection result");
            assert!(!det.detected, "seed={seed}: false positive on 2.0 stereo: {det:?}");
        }

        // Perfectly mirror-symmetric 2.0 room must NOT false-positive either (upper band also
        // symmetric, so contrast upper_diff_db - common_mode_db is ~0).
        let mut sym = SimRoom::typical(2, 9);
        sym.mic = Point3::new(sym.dims.width * 0.5, 3.4, 1.1);
        sym.speakers[0].pos = Point3::new(1.2, 1.0, 1.0);
        sym.speakers[1].pos = Point3::new(sym.dims.width - 1.2, 1.0, 1.0);
        sym.speakers[0].aim = sym.mic;
        sym.speakers[1].aim = sym.mic;
        sym.speakers[0].gain_db = 0.0;
        sym.speakers[1].gain_db = 0.0;
        let m_sym = run_stereo(&sym);
        let det_sym = detect_shared_sub(&m_sym, 0, 1).expect("detection result");
        assert!(!det_sym.detected, "false positive on perfectly symmetric 2.0: {det_sym:?}");
    }

    #[test]
    fn two_pass_extraction_reconstructs_exact_sum_and_aligns_inverted_delayed_sub() {
        let mut room = SimRoom::stereo_shared_sub(42);
        {
            let ss = room.shared_sub.as_mut().unwrap();
            ss.crossover_hz = 80.0;
            ss.delay_s = 0.0055; // 5.5 ms late
            ss.invert = true; // polarity inverted
            ss.sum_gain = 0.5;
        }

        // Pass 1: Sub OFF (different latency & clock drift, just like a real separate run).
        let mut pass1_room = room.clone();
        pass1_room.shared_sub.as_mut().unwrap().muted = true;
        pass1_room.seed = 101;
        pass1_room.latency_s = 0.09;
        pass1_room.drift_ppm = 45.0;
        let m_mains = run_stereo(&pass1_room);

        // Pass 2: Sub ON (different latency & opposite clock drift).
        let mut pass2_room = room.clone();
        pass2_room.shared_sub.as_mut().unwrap().muted = false;
        pass2_room.seed = 202;
        pass2_room.latency_s = 0.21;
        pass2_room.drift_ppm = -55.0;
        let m_full = run_stereo(&pass2_room);

        let res = extract_stereo_sub(&m_mains, &m_full, 0, 1, 2).expect("extraction succeeds");
        assert_eq!(res.measurement.speakers.len(), 3);
        assert!(res.sub_snr_db > 30.0, "low sub SNR: {}", res.sub_snr_db);
        assert!(res.hf_match_rms_db < 0.5, "HF mismatch: {}", res.hf_match_rms_db);
        assert!(
            (res.estimated_crossover_hz - 80.0).abs() <= 20.0,
            "estimated crossover {}",
            res.estimated_crossover_hz
        );

        // Superposition check: L_mains + R_mains + Sub_extracted must match M_L + M_R within <0.25 dB
        // across 25–200 Hz.
        let p_sep = Prepared::new(&res.measurement, &[0, 1, 2]).unwrap();
        let p_full = Prepared::new(&m_full, &[0, 1]).unwrap();
        let s_sep = Spectrum::from_power(
            p_sep.combine(&[MemberCfg::default(); 3]).iter().map(|v| v.norm_sqr()).collect(),
            p_sep.df(),
        );
        let s_full = Spectrum::from_power(
            p_full.combine(&[MemberCfg::default(); 2]).iter().map(|v| v.norm_sqr()).collect(),
            p_full.df(),
        );
        let g = log_grid(25.0, 200.0, 48);
        let db_sep = s_sep.smoothed_db(&g, 6.0, None);
        let db_full = s_full.smoothed_db(&g, 6.0, None);
        let max_err = db_sep.iter().zip(&db_full).map(|(a, b)| (a - b).abs()).fold(0.0_f64, f64::max);
        assert!(max_err < 0.25, "extracted 2.1 sum deviates from measured 2.1 sum by {max_err:.3} dB");

        // Alignment check: `align_subs` on the extracted sub must recover the inverted polarity and
        // ~5.5 ms delay offset (and improve the alignment cost).
        let base = [MemberCfg { xover: Xover::None, ..Default::default() }; 3];
        let align =
            align_subs(&[&p_sep], &base, &[false, false, true], res.estimated_crossover_hz, &TargetCurve::default())
                .expect("alignment");
        let sub_s = align.subs[0];
        assert!(sub_s.invert, "expected polarity inversion to be detected: {align:?}");
        assert!(
            (sub_s.delay_ms + 5.5).abs() <= 1.5,
            "expected delay near -5.5 ms, got {:.2} ms ({align:?})",
            sub_s.delay_ms
        );
        assert!(align.efficiency_after_db > align.efficiency_before_db, "{align:?}");
        assert!(align.rms_after_db <= align.rms_before_db + 0.05, "{align:?}");
    }

    #[test]
    fn extraction_rejects_moved_mic_and_missing_sub() {
        let mut room = SimRoom::stereo_shared_sub(55);
        room.shared_sub.as_mut().unwrap().muted = true;
        let m_mains = run_stereo(&room);

        // Sub still muted in Pass 2 → NoSubDetected.
        let mut room_still_off = room.clone();
        room_still_off.seed += 1;
        let m_still_off = run_stereo(&room_still_off);
        assert_eq!(extract_stereo_sub(&m_mains, &m_still_off, 0, 1, 2).unwrap_err(), SeparateSubError::NoSubDetected);

        // Volume changed by +4 dB between passes → MainsChanged.
        let mut room_louder = room.clone();
        room_louder.shared_sub.as_mut().unwrap().muted = false;
        room_louder.gain_db += 4.0;
        room_louder.seed += 2;
        let m_louder = run_stereo(&room_louder);
        assert!(matches!(extract_stereo_sub(&m_mains, &m_louder, 0, 1, 2), Err(SeparateSubError::MainsChanged { .. })));
    }
}
