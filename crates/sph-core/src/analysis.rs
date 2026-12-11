//! Turn a recording of a [`MeasurementPlan`] into per-speaker impulse responses and delays.
//!
//! Steps:
//! 1. Convert the mic's nominal sample rate to the program rate (if they differ).
//! 2. Deconvolve the *whole* recording with the sweep: every sweep event becomes an impulse
//!    response at "event start + system latency + acoustic delay".
//! 3. Find the unknown system latency by sliding the known event schedule over a 1 ms
//!    envelope of that signal (robust to noise and to which speaker is loudest).
//! 4. Refine the two reference-sweep arrivals to sub-sample precision. Their spacing versus
//!    the scheduled spacing is the clock ratio ρ between the USB mic and the DAC.
//! 5. Resample the original recording once by (rate ratio × ρ), deconvolve again, refine all
//!    arrivals. Now recording time == program time + constant, so every speaker's delay
//!    relative to the reference speaker is `(arrival − scheduled start) − reference offset`.
//!
//! Every [`SpeakerCapture`] also records where its impulse response starts on that common,
//! drift-corrected time axis ([`SpeakerCapture::start_s`]). That is what makes coherent sums
//! possible: L + R as heard together, or mains + subwoofer through a crossover.
//!
//! Arrivals use the *first* strong envelope maximum ([`refine_first_arrival`]), not the
//! strongest one, so a reflection louder than the direct sound cannot shift a distance.

use crate::deconv::deconvolve;
use crate::lin_to_db;
use crate::plan::{EventKind, MeasurementPlan};
use crate::resample::resample;
use crate::response::{log_grid, window_ir, Spectrum};
use crate::timing::{abs_argmax, refine_first_arrival, refine_peak, PeakEstimate};
use crate::window::fade_out;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub struct AnalysisSettings {
    /// IR window: time kept before the direct sound. Generous, because a subwoofer's sound
    /// builds up slowly and its "arrival" is late relative to its onset.
    pub ir_pre_s: f64,
    /// IR window: time kept after the direct sound (sets low-frequency resolution).
    pub ir_post_s: f64,
    /// How much earlier than the reference a speaker's sound may arrive.
    pub search_before_s: f64,
    /// How much later than the reference a speaker's sound may arrive.
    pub search_after_s: f64,
    /// Reject runs whose mic/DAC clock mismatch exceeds this.
    pub max_drift_ppm: f64,
    /// Minimum IR peak-to-noise ratio (dB) to accept a speaker as detected.
    pub min_detect_snr_db: f64,
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        Self {
            ir_pre_s: 0.030,
            ir_post_s: 0.500,
            search_before_s: 0.045,
            search_after_s: 0.060,
            max_drift_ppm: 1000.0,
            min_detect_snr_db: 15.0,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum AnalysisError {
    #[error("the recording is too short: the microphone stopped early or never started")]
    RecordingTooShort,
    #[error("the microphone recorded silence: check the microphone selection and that it isn't muted")]
    Silence,
    #[error("no sweep was detected from output channel {}: check the speaker selection, wiring and volume", .channel + 1)]
    SpeakerNotDetected { channel: usize },
    #[error("the microphone and playback clocks differ by {0:.0} ppm, which is implausible; measure again")]
    ClockMismatch(f64),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpeakerCapture {
    pub channel: usize,
    /// Windowed impulse response around the direct sound (program sample rate).
    #[serde(with = "crate::codec::samples")]
    pub ir: Vec<f64>,
    /// Fractional index of the direct-sound arrival inside `ir`.
    pub peak_in_ir: f64,
    /// Arrival time relative to the reference speaker, seconds (positive = later = farther).
    pub delay_s: f64,
    /// Time of `ir[0]` on the run's common time axis (0 = the reference speaker's arrival),
    /// seconds. Two captures of the same run add up coherently when aligned on this axis.
    pub start_s: f64,
    /// Peak (envelope) amplitude of the IR.
    pub peak_amplitude: f64,
    /// IR peak-to-noise ratio, dB.
    pub snr_db: f64,
}

/// An extra sweep of the reference speaker at a different level (chain check).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeCapture {
    pub gain_db: f64,
    pub capture: SpeakerCapture,
}

/// Total harmonic distortion (2nd–5th) of the reference speaker at one fundamental frequency.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThdPoint {
    pub freq_hz: f64,
    /// THD, percent.
    pub percent: f64,
    /// The harmonics were below the noise: `percent` is an upper bound.
    pub noise_limited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Measurement {
    /// Sample rate of the IRs (= program rate).
    pub fs: f64,
    pub input_rate: f64,
    pub reference_channel: usize,
    /// One per measured speaker, in plan order (reference first).
    pub speakers: Vec<SpeakerCapture>,
    /// The reference speaker again, from the last sweep of the run. Comparing it with the
    /// first gives the measurement noise *within* one run (noise, movement, time variance).
    #[serde(default)]
    pub reference_last: Option<SpeakerCapture>,
    /// Chain-check probes (empty for normal measurements).
    #[serde(default)]
    pub probes: Vec<ProbeCapture>,
    /// Harmonic distortion of the reference speaker at the measurement level.
    #[serde(default)]
    pub thd: Vec<ThdPoint>,
    /// Mic clock relative to DAC clock, ppm.
    pub clock_drift_ppm: f64,
    /// Playback→capture latency including the acoustic path to the reference speaker.
    pub latency_s: f64,
    /// RMS dB difference between the two reference sweeps (100 Hz–10 kHz, 1/6 octave).
    pub repeatability_db: Option<f64>,
    pub input_peak_dbfs: f64,
}

impl Measurement {
    pub fn capture(&self, channel: usize) -> Option<&SpeakerCapture> {
        self.speakers.iter().find(|c| c.channel == channel)
    }

    /// A copy with the reference speaker's capture replaced by its last sweep: the "same"
    /// measurement with independent noise on the reference, for estimating score noise.
    pub fn with_reference_last(&self) -> Option<Measurement> {
        let last = self.reference_last.clone()?;
        let mut m = self.clone();
        if let Some(c) = m.speakers.iter_mut().find(|c| c.channel == self.reference_channel) {
            *c = last;
        }
        m.reference_last = None;
        Some(m)
    }
}

/// Analyze a recording of `plan`. `recording` is mono at `input_rate`.
pub fn analyze(
    recording: &[f32],
    input_rate: f64,
    plan: &MeasurementPlan,
    s: &AnalysisSettings,
) -> Result<Measurement, AnalysisError> {
    let fs = plan.fs as f64;
    let n_ev = plan.events.len();
    let raw: Vec<f64> = recording.iter().map(|&v| v as f64).collect();
    let input_peak = raw.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if input_peak < 1e-7 {
        return Err(AnalysisError::Silence);
    }
    let nominal = input_rate / fs;
    let last = plan.events[n_ev - 1];
    if (raw.len() as f64 / nominal) < (last.start + plan.sweep.len()) as f64 {
        return Err(AnalysisError::RecordingTooShort);
    }
    let band = (plan.sweep.f_start, plan.sweep.f_end);

    // Pass 1: nominal rate only.
    let h1 = {
        let rec1 = resample(&raw, nominal);
        deconvolve(&rec1, &plan.sweep.samples, fs, band)
    };
    let coarse = locate_events(&h1, plan, fs, s)?;

    let hw = (0.02 * fs) as usize;
    let a0 = refine_peak(&h1, coarse[0], hw, 8).position;
    let a1 = refine_peak(&h1, coarse[n_ev - 1], hw, 8).position;
    let s0 = plan.events[0].start as f64;
    let s1 = last.start as f64;
    let rho = (a1 - a0) / (s1 - s0);
    let drift_ppm = (rho - 1.0) * 1e6;
    if !drift_ppm.is_finite() || drift_ppm.abs() > s.max_drift_ppm {
        return Err(AnalysisError::ClockMismatch(drift_ppm));
    }

    // Pass 2: drift-corrected.
    let total_ratio = nominal * rho;
    let h2 = if (total_ratio - 1.0).abs() < 1e-10 {
        h1
    } else {
        drop(h1);
        let rec2 = resample(&raw, total_ratio);
        deconvolve(&rec2, &plan.sweep.samples, fs, band)
    };
    let arrivals: Vec<PeakEstimate> =
        coarse.iter().map(|&c| refine_first_arrival(&h2, ((c as f64) / rho).round() as usize, hw, 8, fs)).collect();
    let off0 = arrivals[0].position - s0;
    let off1 = arrivals[n_ev - 1].position - s1;
    let offset = 0.5 * (off0 + off1);
    let noise = robust_noise(&h2);

    let capture = |ei: usize| -> SpeakerCapture {
        let arr = arrivals[ei];
        let ev = plan.events[ei];
        let delay_s = (arr.position - ev.start as f64 - offset) / fs;
        let (ir, peak_in_ir) = window_ir(&h2, arr.position, fs, s.ir_pre_s, s.ir_post_s);
        let gain = crate::db_to_lin(-ev.gain_db);
        let ir: Vec<f64> = ir.iter().map(|v| v * gain).collect();
        SpeakerCapture {
            channel: ev.channel,
            ir,
            peak_in_ir,
            delay_s,
            start_s: delay_s - peak_in_ir / fs,
            peak_amplitude: arr.amplitude * gain,
            snr_db: lin_to_db(arr.amplitude / noise.max(1e-300)),
        }
    };

    let mut speakers = Vec::with_capacity(plan.speakers.len());
    for &ch in &plan.speakers {
        let ei = plan.events.iter().position(|e| e.channel == ch).expect("every speaker has an event");
        let cap = capture(ei);
        if cap.snr_db < s.min_detect_snr_db {
            return Err(AnalysisError::SpeakerNotDetected { channel: ch });
        }
        speakers.push(cap);
    }
    let reference_last = capture(n_ev - 1);
    let probes: Vec<ProbeCapture> = plan
        .events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == EventKind::Probe)
        .map(|(ei, e)| ProbeCapture { gain_db: e.gain_db, capture: capture(ei) })
        .collect();

    let repeatability_db = {
        let grid = log_grid(100.0, 10_000.0, 60);
        let a = Spectrum::from_ir(&speakers[0].ir, fs, 32_768).smoothed_db(&grid, 6.0, None);
        let b = Spectrum::from_ir(&reference_last.ir, fs, 32_768).smoothed_db(&grid, 6.0, None);
        let ms = a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / grid.len() as f64;
        Some(ms.sqrt())
    };
    let thd = harmonic_distortion(&h2, arrivals[0].position, plan, fs);

    debug_assert_eq!(plan.events[0].kind, EventKind::ReferenceFirst);
    Ok(Measurement {
        fs,
        input_rate,
        reference_channel: plan.reference_channel(),
        speakers,
        reference_last: Some(reference_last),
        probes,
        thd,
        clock_drift_ppm: drift_ppm,
        latency_s: offset / fs,
        repeatability_db,
        input_peak_dbfs: lin_to_db(input_peak),
    })
}

/// Fundamentals at which distortion is reported, Hz.
pub const THD_FREQS: [f64; 12] = [31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 160.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0];

/// THD of the reference speaker from the harmonic impulse responses the exponential sweep
/// separates in time (Farina): the k-th harmonic lands `L ln k` before the linear response.
fn harmonic_distortion(h: &[f64], arrival: f64, plan: &MeasurementPlan, fs: f64) -> Vec<ThdPoint> {
    const MAX_K: u32 = 5;
    let rate = plan.sweep.rate;
    let pre = (0.002 * fs) as usize;
    // Short enough that harmonic k's window ends before harmonic k-1 begins.
    let len = ((rate * (5.0f64 / 4.0).ln() * 0.8).min(0.06) * fs) as usize;
    let cut = |center: f64| -> Option<Spectrum> {
        let c = center.round();
        if c < pre as f64 || c as usize + len >= h.len() {
            return None;
        }
        let start = c as usize - pre;
        let mut seg = h[start..start + pre + len].to_vec();
        let fade = len / 2;
        fade_out(&mut seg, fade);
        Some(Spectrum::from_ir(&seg, fs, 8_192))
    };
    let Some(fund) = cut(arrival) else { return Vec::new() };
    let harmonics: Vec<Option<Spectrum>> = (2..=MAX_K).map(|k| cut(arrival - rate * (k as f64).ln() * fs)).collect();
    // Noise reference: the same window well before the highest harmonic.
    let noise = cut(arrival - rate * ((MAX_K + 2) as f64).ln() * fs);
    let band = |s: &Spectrum, f: f64| -> f64 {
        let g = [f];
        10f64.powf(s.smoothed_db(&g, 3.0, None)[0] / 10.0)
    };
    THD_FREQS
        .iter()
        .filter(|&&f| f >= plan.sweep.f_start * 1.5 && 2.0 * f < plan.sweep.f_end)
        .map(|&f| {
            let p1 = band(&fund, f);
            let mut ph = 0.0;
            let mut pn = 0.0;
            for (i, hk) in harmonics.iter().enumerate() {
                let k = (i + 2) as f64;
                if k * f >= plan.sweep.f_end {
                    continue;
                }
                if let Some(s) = hk {
                    ph += band(s, k * f);
                }
                if let Some(n) = &noise {
                    pn += band(n, k * f);
                }
            }
            let clean = (ph - pn).max(0.0);
            let noise_limited = clean < pn;
            let p = if noise_limited { pn.max(ph) } else { clean };
            ThdPoint { freq_hz: f, percent: 100.0 * (p / p1.max(1e-300)).sqrt(), noise_limited }
        })
        .collect()
}

/// Robust noise RMS estimate of a mostly-noise signal (median absolute value / 0.6745).
fn robust_noise(h: &[f64]) -> f64 {
    if h.is_empty() {
        return 0.0;
    }
    let mut a: Vec<f64> = h.iter().map(|v| v.abs()).collect();
    let mid = a.len() / 2;
    let (_, m, _) = a.select_nth_unstable_by(mid, |x, y| x.total_cmp(y));
    *m / 0.6745
}

/// Coarse (sample-accurate) location of every sweep event in the deconvolved signal `h`.
fn locate_events(
    h: &[f64],
    plan: &MeasurementPlan,
    fs: f64,
    s: &AnalysisSettings,
) -> Result<Vec<usize>, AnalysisError> {
    let block = ((fs / 1000.0).round() as usize).max(1);
    let nb = h.len() / block;
    if nb < 10 {
        return Err(AnalysisError::RecordingTooShort);
    }
    // 1 ms peak envelope.
    let m: Vec<f64> =
        (0..nb).map(|b| h[b * block..(b + 1) * block].iter().fold(0.0f64, |a, v| a.max(v.abs()))).collect();
    let before = (s.search_before_s * 1000.0).round() as isize;
    let after = (s.search_after_s * 1000.0).round() as isize;
    // Sliding max over [b - before, b + after]: tolerates per-speaker distance differences.
    let mm: Vec<f64> = (0..nb as isize)
        .map(|b| {
            let lo = (b - before).max(0) as usize;
            let hi = ((b + after).max(0) as usize).min(nb - 1);
            m[lo..=hi].iter().copied().fold(0.0, f64::max)
        })
        .collect();
    let ev: Vec<isize> = plan.events.iter().map(|e| (e.start / block) as isize).collect();
    let d_min = -ev[0];
    let d_max = nb as isize - 1 - ev[ev.len() - 1];
    if d_max < d_min {
        return Err(AnalysisError::RecordingTooShort);
    }
    // Latency (in blocks) that best explains the schedule; take the middle of a plateau.
    let mut best = -1.0f64;
    let (mut best_lo, mut best_hi) = (d_min, d_min);
    for d in d_min..=d_max {
        let score: f64 = ev
            .iter()
            .map(|&b| {
                let i = b + d;
                if i >= 0 && (i as usize) < nb {
                    mm[i as usize]
                } else {
                    0.0
                }
            })
            .sum();
        let tol = best.abs() * 1e-12;
        if score > best + tol {
            best = score;
            best_lo = d;
            best_hi = d;
        } else if (score - best).abs() <= tol && best_hi == d - 1 {
            best_hi = d;
        }
    }
    let d = (best_lo + best_hi) / 2;

    let mut sorted = m.clone();
    let mid = sorted.len() / 2;
    let noise_block = *sorted.select_nth_unstable_by(mid, |x, y| x.total_cmp(y)).1;
    let threshold = noise_block * 10f64.powf(s.min_detect_snr_db / 20.0) * 0.5;

    let mut out = Vec::with_capacity(ev.len());
    for (k, &b) in ev.iter().enumerate() {
        let lo = ((b + d - before).max(0) as usize) * block;
        let hi = (((b + d + after + 1).max(0) as usize) * block).min(h.len());
        let idx = abs_argmax(h, lo, hi).ok_or(AnalysisError::RecordingTooShort)?;
        let event_threshold = threshold * crate::db_to_lin(plan.events[k].gain_db);
        if h[idx].abs() < event_threshold {
            return Err(AnalysisError::SpeakerNotDetected { channel: plan.events[k].channel });
        }
        out.push(idx);
    }
    Ok(out)
}
