//! Group delay and time–frequency analysis of an impulse response.
//!
//! **Group delay** τ(f) = −dφ/dω: when each frequency "arrives". It is computed without phase
//! unwrapping, from the identity τ = Re{ FFT(n·h) / FFT(h) } (in samples), and smoothed by a
//! power-weighted fractional-octave average (Σ Re{N·H*} / Σ |H|²), so deep notches, where
//! the raw value is meaningless, carry little weight.
//!
//! - **Total**: relative to the direct-sound peak (0 ms = arrives with the direct sound).
//! - **Minimum phase**: the group delay a minimum-phase system with the same magnitude would
//!   have (real-cepstrum method). Boundary dips and modes that EQ could fix are mostly here.
//! - **Excess** = total − minimum phase: delay that EQ cannot remove (reflections, late
//!   arrivals, crossover / time misalignment, ringing that is not minimum phase).
//!
//! **Time–frequency map**: the energy envelope of the IR in constant-relative-bandwidth
//! (Gaussian, wavelet-like) bands, on a log-frequency × linear-time grid. Its ridge follows
//! the group delay; long vertical streaks are ringing (room modes).

use crate::fft::{ifft_complex, irfft, rfft};
use rustfft::num_complex::Complex64;

/// Group delay curves on a frequency grid, in milliseconds.
#[derive(Clone, Debug, Default)]
pub struct GroupDelay {
    pub total_ms: Vec<f64>,
    pub min_phase_ms: Vec<f64>,
    pub excess_ms: Vec<f64>,
}

/// FFT length used for group delay analysis of `ir`.
fn fft_len(ir: &[f64]) -> usize {
    ir.len().max(32_768).next_power_of_two()
}

/// Prefix sums for band averages.
fn prefix(v: &[f64]) -> Vec<f64> {
    let mut p = Vec::with_capacity(v.len() + 1);
    p.push(0.0);
    let mut acc = 0.0;
    for x in v {
        acc += x;
        p.push(acc);
    }
    p
}

/// Power-weighted fractional-octave average of `num/den` at each grid frequency.
fn weighted_smooth(num: &[f64], den: &[f64], df: f64, grid: &[f64], octave_fraction: f64) -> Vec<f64> {
    let pn = prefix(num);
    let pd = prefix(den);
    let last = num.len() - 1;
    let k = 2f64.powf(1.0 / (2.0 * octave_fraction.max(1.0)));
    grid.iter()
        .map(|&f| {
            let c = (f / df).round() as usize;
            let mut lo = ((f / k) / df).ceil() as usize;
            let mut hi = (((f * k) / df).floor() as usize).min(last);
            if hi < lo {
                lo = c.min(last);
                hi = lo;
            }
            // At least ±1 bin, so the derivative-based value is never a single noisy bin.
            lo = lo.min(c.saturating_sub(1));
            hi = hi.max((c + 1).min(last));
            let d = pd[hi + 1] - pd[lo];
            if d > 0.0 {
                (pn[hi + 1] - pn[lo]) / d
            } else {
                0.0
            }
        })
        .collect()
}

/// Compute total / minimum-phase / excess group delay of `ir` (time zero at `peak_in_ir`),
/// smoothed to 1/`octave_fraction` octave, on `grid`.
pub fn group_delay(ir: &[f64], peak_in_ir: f64, fs: f64, grid: &[f64], octave_fraction: f64) -> GroupDelay {
    if ir.len() < 16 || grid.is_empty() {
        return GroupDelay::default();
    }
    let n = fft_len(ir);
    let df = fs / n as f64;
    let h = rfft(ir, n);
    let nh: Vec<f64> = ir.iter().enumerate().map(|(i, v)| (i as f64 - peak_in_ir) * v).collect();
    let hn = rfft(&nh, n);
    let power: Vec<f64> = h.iter().map(|c| c.norm_sqr()).collect();
    let cross: Vec<f64> = h.iter().zip(&hn).map(|(a, b)| (b * a.conj()).re).collect();

    // Minimum phase via the real cepstrum.
    let max_p = power.iter().copied().fold(0.0, f64::max);
    let floor = (max_p * 1e-8).max(1e-300); // −80 dB
    let log_mag: Vec<Complex64> = power.iter().map(|&p| Complex64::new(0.5 * p.max(floor).ln(), 0.0)).collect();
    let cep = irfft(log_mag, n);
    let mut folded = vec![0.0; n];
    folded[0] = cep[0];
    for i in 1..n / 2 {
        folded[i] = 2.0 * cep[i];
    }
    folded[n / 2] = cep[n / 2];
    // τ_min = Re{ FFT(i · ĉ[i]) } samples.
    let ic: Vec<f64> = folded.iter().enumerate().map(|(i, c)| i as f64 * c).collect();
    let tau_min = rfft(&ic, n);
    let cross_min: Vec<f64> = tau_min.iter().zip(&power).map(|(t, p)| t.re * p).collect();

    let to_ms = 1000.0 / fs;
    let total: Vec<f64> =
        weighted_smooth(&cross, &power, df, grid, octave_fraction).iter().map(|v| v * to_ms).collect();
    let minp: Vec<f64> =
        weighted_smooth(&cross_min, &power, df, grid, octave_fraction).iter().map(|v| v * to_ms).collect();
    let excess = total.iter().zip(&minp).map(|(t, m)| t - m).collect();
    GroupDelay { total_ms: total, min_phase_ms: minp, excess_ms: excess }
}

/// Approximate audibility threshold of group delay (ms) at `f`: Blauert & Laws (1978) above
/// 500 Hz; below that, 1.6 periods (which meets their 3.2 ms at 500 Hz). A rough guide only.
pub fn audibility_threshold_ms(f: f64) -> f64 {
    const PTS: [(f64, f64); 5] = [(500.0, 3.2), (1_000.0, 2.0), (2_000.0, 1.0), (4_000.0, 1.5), (8_000.0, 2.0)];
    if f <= PTS[0].0 {
        return 1.6 / f.max(1.0) * 1000.0;
    }
    for w in PTS.windows(2) {
        let ((f0, t0), (f1, t1)) = (w[0], w[1]);
        if f <= f1 {
            let t = (f / f0).ln() / (f1 / f0).ln();
            return t0 + (t1 - t0) * t;
        }
    }
    PTS[PTS.len() - 1].1
}

/// Energy over time and frequency: `values[ti * freqs.len() + fi]` in dB (re the global max),
/// for `times_ms` measured from the direct-sound peak.
#[derive(Clone, Debug, Default)]
pub struct TimeFrequencyMap {
    pub freqs: Vec<f64>,
    pub times_ms: Vec<f64>,
    pub values_db: Vec<f64>,
}

impl TimeFrequencyMap {
    pub fn at(&self, ti: usize, fi: usize) -> f64 {
        self.values_db[ti * self.freqs.len() + fi]
    }
}

/// Compute a wavelet-like time–frequency map of `ir`. `q` sets the bandwidth (σ_f = f / q):
/// higher q = sharper in frequency, blurrier in time.
#[allow(clippy::too_many_arguments)]
pub fn time_frequency_map(
    ir: &[f64],
    peak_in_ir: f64,
    fs: f64,
    freqs: &[f64],
    t_start_ms: f64,
    t_end_ms: f64,
    n_times: usize,
    q: f64,
) -> TimeFrequencyMap {
    let n_times = n_times.max(2);
    let times_ms: Vec<f64> =
        (0..n_times).map(|i| t_start_ms + (t_end_ms - t_start_ms) * i as f64 / (n_times - 1) as f64).collect();
    let nf = freqs.len();
    let mut values = vec![-200.0; nf * n_times];
    if ir.len() < 16 || nf == 0 {
        return TimeFrequencyMap { freqs: freqs.to_vec(), times_ms, values_db: values };
    }
    let n = fft_len(ir);
    let df = fs / n as f64;
    let h = rfft(ir, n);
    let mut buf = vec![Complex64::new(0.0, 0.0); n];
    let mut global_max = 0.0f64;
    for (fi, &fc) in freqs.iter().enumerate() {
        let sigma = (fc / q).max(df);
        let lo = ((fc - 4.0 * sigma) / df).floor().max(1.0) as usize;
        let hi = (((fc + 4.0 * sigma) / df).ceil() as usize).min(h.len() - 1);
        buf.iter_mut().for_each(|c| *c = Complex64::new(0.0, 0.0));
        for (k, slot) in buf.iter_mut().enumerate().take(hi + 1).skip(lo) {
            let x = (k as f64 * df - fc) / sigma;
            *slot = h[k] * (2.0 * (-0.5 * x * x).exp());
        }
        ifft_complex(&mut buf);
        let scale = 1.0 / n as f64;
        for (ti, &t) in times_ms.iter().enumerate() {
            let pos = peak_in_ir + t / 1000.0 * fs;
            let i0 = pos.floor();
            let frac = pos - i0;
            let i0 = i0 as isize;
            let get = |i: isize| -> f64 {
                if i < 0 || i as usize >= n {
                    0.0
                } else {
                    buf[i as usize].norm() * scale
                }
            };
            let v = get(i0) * (1.0 - frac) + get(i0 + 1) * frac;
            global_max = global_max.max(v);
            values[ti * nf + fi] = v;
        }
    }
    let g = global_max.max(1e-300);
    for v in &mut values {
        *v = 20.0 * (*v / g).max(1e-10).log10();
    }
    TimeFrequencyMap { freqs: freqs.to_vec(), times_ms, values_db: values }
}

/// How long one frequency keeps sounding after its direct sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ringing {
    pub freq_hz: f64,
    /// Time to fade 20 dB below its peak, with the analysis filter's own decay taken out.
    pub decay_ms: f64,
    /// It had not faded 20 dB by the end of the map: `decay_ms` is a lower bound.
    pub open: bool,
}

/// Decay drop that defines "ringing", dB.
pub const RINGING_DROP_DB: f64 = 20.0;

/// Time the analysis filter of [`time_frequency_map`] (bandwidth f / `q`) takes to fall
/// [`RINGING_DROP_DB`] below its peak for a perfect impulse at `f`, ms. Its envelope is a Gaussian
/// exp(−(2πσt)²/2), which drops 20 dB at t = √(2 ln 10) / (2πσ).
pub fn kernel_decay_ms(f: f64, q: f64) -> f64 {
    let sigma = f / q;
    (2.0 * 10f64.ln()).sqrt() / (2.0 * std::f64::consts::PI * sigma) * 1000.0
}

/// Ringing at every frequency of `map` (made with bandwidth `q`): time from each frequency's peak
/// until it is [`RINGING_DROP_DB`] lower, with the analysis filter's own decay k taken out in
/// quadrature, √(t² − k²). A perfect impulse then reads ≈ 0 ms everywhere (otherwise the lowest
/// frequencies always "ring" most), and a resonance reads close to its true 20 dB decay (plain
/// t − k undershoots it by up to k).
pub fn ringing_decays(map: &TimeFrequencyMap, q: f64) -> Vec<Ringing> {
    let nf = map.freqs.len();
    let nt = map.times_ms.len();
    if nt == 0 || map.values_db.len() < nf * nt {
        return Vec::new();
    }
    (0..nf)
        .map(|fi| {
            let (tp, peak) =
                (0..nt).map(|ti| (ti, map.at(ti, fi))).fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
            let t = |ti: usize| map.times_ms[ti];
            // Peak time between grid steps: vertex of the parabola through the three top points.
            let t_peak = if tp > 0 && tp + 1 < nt {
                let (a, b, c) = (map.at(tp - 1, fi), peak, map.at(tp + 1, fi));
                let den = a - 2.0 * b + c;
                let off = if den < 0.0 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
                t(tp) + off * (t(tp + 1) - t(tp))
            } else {
                t(tp)
            };
            let level = peak - RINGING_DROP_DB;
            let (t_end, open) = match (tp + 1..nt).find(|&ti| map.at(ti, fi) < level) {
                // Linear in dB between the last point above the level and the first below it.
                Some(ti) => {
                    let (a, b) = (map.at(ti - 1, fi), map.at(ti, fi));
                    (t(ti - 1) + (a - level) / (a - b) * (t(ti) - t(ti - 1)), false)
                }
                None => (t(nt - 1), true),
            };
            let f = map.freqs[fi];
            let raw = (t_end - t_peak).max(0.0);
            let k = kernel_decay_ms(f, q);
            Ringing { freq_hz: f, decay_ms: (raw * raw - k * k).max(0.0).sqrt(), open }
        })
        .collect()
}

/// The longest-ringing frequencies, longest first, at most `n`, at least 1/3 octave apart.
pub fn longest_ringing(decays: &[Ringing], n: usize) -> Vec<Ringing> {
    let mut sorted = decays.to_vec();
    sorted.sort_by(|a, b| b.decay_ms.total_cmp(&a.decay_ms));
    let mut picked: Vec<Ringing> = Vec::new();
    for d in sorted {
        if picked.len() == n {
            break;
        }
        if picked.iter().all(|p| (d.freq_hz / p.freq_hz).log2().abs() > 1.0 / 3.0) {
            picked.push(d);
        }
    }
    picked
}

/// Time–frequency settings used for bass ringing: start and end (ms) and bandwidth q.
pub const BASS_TF: (f64, f64, f64) = (-20.0, 400.0, 8.0);

/// Ringing at every frequency from 20 to 300 Hz (where room modes ring), from the same analysis
/// as the bass view of the time–frequency map. Empty if `ir` is too short to analyse.
pub fn bass_ringing_decays(ir: &[f64], peak_in_ir: f64, fs: f64) -> Vec<Ringing> {
    if ir.len() < 16 {
        return Vec::new();
    }
    let (t0, t1, q) = BASS_TF;
    let freqs = crate::response::log_grid(20.0, 300.0, 120);
    let map = time_frequency_map(ir, peak_in_ir, fs, &freqs, t0, t1, 200, q);
    ringing_decays(&map, q)
}

/// The longest of `decays` at or above `f_lo` Hz. Frequencies the system does not reproduce are
/// left out: there the "decay" is mostly noise, not a room mode you can hear.
pub fn longest_ringing_above(decays: &[Ringing], f_lo: f64) -> Option<Ringing> {
    let kept: Vec<Ringing> = decays.iter().copied().filter(|d| d.freq_hz >= f_lo).collect();
    longest_ringing(&kept, 1).into_iter().next()
}

/// The longest ringing between `f_lo` and 300 Hz (see [`bass_ringing_decays`]). `None` if `ir`
/// is too short to analyse.
pub fn bass_ringing(ir: &[f64], peak_in_ir: f64, fs: f64, f_lo: f64) -> Option<Ringing> {
    longest_ringing_above(&bass_ringing_decays(ir, peak_in_ir, fs), f_lo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::Biquad;
    use crate::resample::fractional_impulse;
    use crate::response::log_grid;

    #[test]
    fn pure_delay_has_constant_group_delay() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 24_000];
        fractional_impulse(&mut ir, 1000.0, 1.0, 0.9);
        // Second arrival 2 ms later would add ripple; pure delay only here.
        let grid = log_grid(50.0, 15_000.0, 60);
        // Time zero 48 samples (1 ms) before the impulse.
        let gd = group_delay(&ir, 952.0, fs, &grid, 6.0);
        for (f, t) in grid.iter().zip(&gd.total_ms) {
            assert!((t - 1.0).abs() < 0.02, "{f} Hz: {t} ms");
        }
        // A pure delay is all excess phase.
        for (f, m) in grid.iter().zip(&gd.min_phase_ms) {
            assert!(m.abs() < 0.05, "{f} Hz: min phase {m} ms");
        }
    }

    #[test]
    fn highpass_is_minimum_phase() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 24_000];
        ir[100] = 1.0;
        Biquad::highpass(fs, 60.0, 0.707).process(&mut ir);
        let grid = log_grid(30.0, 2_000.0, 40);
        let gd = group_delay(&ir, 100.0, fs, &grid, 12.0);
        // Group delay rises toward the cutoff, and is (almost) entirely minimum phase.
        assert!(gd.total_ms[0] > 2.0, "{}", gd.total_ms[0]);
        for (f, e) in grid.iter().zip(&gd.excess_ms) {
            assert!(e.abs() < 0.3, "{f} Hz: excess {e} ms");
        }
    }

    #[test]
    fn threshold_guide() {
        assert!((audibility_threshold_ms(500.0) - 3.2).abs() < 1e-9);
        assert!((audibility_threshold_ms(2_000.0) - 1.0).abs() < 1e-9);
        assert!((audibility_threshold_ms(50.0) - 32.0).abs() < 1e-9);
    }

    #[test]
    fn impulse_does_not_ring() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 48_000];
        ir[4_000] = 1.0;
        let r = bass_ringing(&ir, 4_000.0, fs, 20.0).unwrap();
        assert!(r.decay_ms < 15.0, "{r:?}");
    }

    #[test]
    fn resonance_rings_at_its_frequency() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 48_000];
        ir[4_000] = 1.0;
        // RBJ peaking: pole Q = Q·A (A = 10^(gain/40)), so 20 dB decay ≈ Q·A·ln10 / (π f).
        let (f0, q, gain) = (50.0, 6.0, 12.0);
        Biquad::peaking(fs, f0, q, gain).process(&mut ir);
        let expected = q * 10f64.powf(gain / 40.0) * 10f64.ln() / (std::f64::consts::PI * f0) * 1000.0;
        let r = bass_ringing(&ir, 4_000.0, fs, 20.0).unwrap();
        assert!((r.freq_hz / f0).log2().abs() < 0.15, "{r:?}");
        assert!((r.decay_ms - expected).abs() < 0.15 * expected, "{r:?} vs {expected:.0} ms");
        assert!(!r.open);
    }

    #[test]
    fn ringing_below_the_low_edge_is_ignored() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 96_000];
        ir[4_000] = 1.0;
        // A long resonance at 22 Hz (below what most speakers play) and a shorter one at 60 Hz.
        Biquad::peaking(fs, 22.0, 8.0, 12.0).process(&mut ir);
        Biquad::peaking(fs, 60.0, 4.0, 9.0).process(&mut ir);
        let all = bass_ringing(&ir, 4_000.0, fs, 20.0).unwrap();
        assert!((all.freq_hz / 22.0).log2().abs() < 0.3, "{all:?}");
        let kept = bass_ringing(&ir, 4_000.0, fs, 30.0).unwrap();
        assert!((kept.freq_hz / 60.0).log2().abs() < 0.2, "{kept:?}");
        assert!(kept.decay_ms < all.decay_ms);
    }

    #[test]
    fn tf_map_peaks_at_arrival() {
        let fs = 48_000.0;
        let mut ir = vec![0.0; 24_000];
        fractional_impulse(&mut ir, 2000.0, 1.0, 0.9);
        let freqs = log_grid(200.0, 10_000.0, 8);
        let map = time_frequency_map(&ir, 2000.0, fs, &freqs, -5.0, 20.0, 101, 6.0);
        for (fi, f) in freqs.iter().enumerate() {
            let (ti, _) = (0..map.times_ms.len()).map(|ti| (ti, map.at(ti, fi))).fold((0, f64::MIN), |a, b| {
                if b.1 > a.1 {
                    b
                } else {
                    a
                }
            });
            assert!(map.times_ms[ti].abs() <= 0.5, "{f} Hz peaks at {} ms", map.times_ms[ti]);
        }
    }
}
