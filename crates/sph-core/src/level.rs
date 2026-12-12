//! "Check level": play band-limited pink noise on one speaker and judge the mic level.

use crate::filters::Biquad;
use crate::plan::{Program, Route};
use crate::rng::Rng;
use crate::window::{fade_in, fade_out};
use crate::{db_to_lin, lin_to_db};

/// Pink noise (100 Hz – 10 kHz) whose RMS matches a sweep with peak `level_dbfs`.
pub fn noise_program(fs: u32, channel: usize, level_dbfs: f64, duration_s: f64, seed: u64) -> Program {
    let fsf = fs as f64;
    let n = (duration_s * fsf) as usize;
    let mut rng = Rng::new(seed);
    // Paul Kellett's refined pink-noise filter.
    let mut b = [0.0f64; 7];
    let mut x: Vec<f64> = (0..n)
        .map(|_| {
            let w = rng.gaussian();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.1538520;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let pink = b.iter().sum::<f64>() + w * 0.5362;
            b[6] = w * 0.115926;
            pink
        })
        .collect();
    Biquad::highpass(fsf, 100.0, 0.707).process(&mut x);
    Biquad::lowpass(fsf, 10_000.0, 0.707).process(&mut x);
    let rms = (x.iter().map(|v| v * v).sum::<f64>() / n.max(1) as f64).sqrt().max(1e-12);
    let target = db_to_lin(level_dbfs.min(0.0)) / std::f64::consts::SQRT_2;
    let g = target / rms;
    x.iter_mut().for_each(|v| *v = (*v * g).clamp(-0.99, 0.99));
    let fade = (0.05 * fsf) as usize;
    fade_in(&mut x, fade);
    fade_out(&mut x, fade);

    let pre = (0.2 * fsf) as usize;
    let tail = (0.3 * fsf) as usize;
    let mut signal = vec![0.0f32; pre + n + tail];
    for (d, s) in signal[pre..pre + n].iter_mut().zip(&x) {
        *d = *s as f32;
    }
    Program { fs, signal, routes: vec![Route { start: pre, end: pre + n, channel }] }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelVerdict {
    TooQuiet,
    Low,
    Good,
    TooLoud,
    Clipping,
}

impl LevelVerdict {
    pub fn message(self) -> &'static str {
        match self {
            LevelVerdict::TooQuiet => {
                "Almost nothing reaches the microphone. Check the speaker and mic selection, then turn the volume up."
            }
            LevelVerdict::Low => "A bit quiet. Results will be noisier; turn the volume up if that's comfortable.",
            LevelVerdict::Good => "Level looks good. You're ready to measure.",
            LevelVerdict::TooLoud => "Very loud at the microphone. Turn the volume down a little.",
            LevelVerdict::Clipping => "The microphone input is clipping. Turn the volume down.",
        }
    }

    /// Judge an RMS / peak level (dBFS) at the microphone.
    pub fn from_levels(rms_dbfs: f64, peak_dbfs: f64) -> Self {
        if peak_dbfs >= -0.5 {
            LevelVerdict::Clipping
        } else if rms_dbfs > -12.0 {
            LevelVerdict::TooLoud
        } else if rms_dbfs < -65.0 {
            LevelVerdict::TooQuiet
        } else if rms_dbfs < -50.0 {
            LevelVerdict::Low
        } else {
            LevelVerdict::Good
        }
    }

    pub fn is_ok(self) -> bool {
        matches!(self, LevelVerdict::Good | LevelVerdict::Low)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelReading {
    /// RMS level while the noise played, dBFS (0 dBFS = full-scale amplitude 1.0).
    pub rms_dbfs: f64,
    pub peak_dbfs: f64,
    pub verdict: LevelVerdict,
}

/// Judge a level-check recording. Uses the loudest half of 100 ms blocks, so latency
/// and silence around the noise do not matter.
pub fn assess_level(recording: &[f32], input_rate: f64) -> LevelReading {
    let block = ((input_rate * 0.1) as usize).max(1);
    let mut powers: Vec<f64> = recording
        .chunks(block)
        .filter(|c| c.len() == block)
        .map(|c| c.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / block as f64)
        .collect();
    powers.sort_by(|a, b| b.total_cmp(a));
    let take = (powers.len() / 2).max(1);
    let mean = if powers.is_empty() { 0.0 } else { powers.iter().take(take).sum::<f64>() / take as f64 };
    let rms_dbfs = 10.0 * mean.max(1e-20).log10();
    let peak = recording.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    let peak_dbfs = lin_to_db(peak);
    let verdict = LevelVerdict::from_levels(rms_dbfs, peak_dbfs);
    LevelReading { rms_dbfs, peak_dbfs, verdict }
}

/// Extra offset REW applies to a miniDSP UMIK "Sens Factor", dB.
///
/// Taken literally, the Sens Factor would be the RMS dBFS reading for a 94 dB SPL calibrator
/// with the OS input volume at maximum. With a real UMIK-1 at 100 % input volume that puts
/// full scale near 96 dB SPL and a quiet room near 10 dB(C), both impossible. REW's default
/// UMIK setup reads 30 dB higher (full scale 126.45 dB SPL for Sens Factor −2.455 dB), which
/// fits the mic's 133 dB max-SPL spec and gives realistic room levels, so we match REW.
/// Users with a trusted reference can override the result with their own SPL calibration.
pub const UMIK_SENS_CORRECTION_DB: f64 = 30.0;

/// SPL offset `K` (dB SPL = RMS dBFS + `K`) for a USB mic with a UMIK-style "Sens Factor".
/// RMS dBFS uses the full-scale sine = −3.01 dBFS convention.
pub fn spl_offset_from_sens_factor(sens_factor_db: f64) -> f64 {
    94.0 - sens_factor_db + UMIK_SENS_CORRECTION_DB
}

/// Convert an RMS level (dBFS, full-scale sine = −3.01 dBFS) to dB SPL with an SPL offset
/// from [`spl_offset_from_sens_factor`] or from a user calibration.
pub fn dbfs_to_spl(rms_dbfs: f64, spl_offset_db: f64) -> f64 {
    rms_dbfs + spl_offset_db
}

/// SPL offset that makes the current reading `rms_dbfs` equal a reference meter's `reference_spl`.
pub fn spl_offset_from_reference(rms_dbfs: f64, reference_spl: f64) -> f64 {
    reference_spl - rms_dbfs
}

/// Frequency weighting for the sound level meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Weighting {
    /// Unweighted (flat).
    #[default]
    Z,
    /// A-weighting (IEC 61672), follows hearing at low levels.
    A,
    /// C-weighting (IEC 61672), nearly flat; common for speaker level calibration.
    C,
}

impl Weighting {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Weighting::A,
            2 => Weighting::C,
            _ => Weighting::Z,
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Weighting::Z => "Z",
            Weighting::A => "A",
            Weighting::C => "C",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct FirstOrder {
    b0: f64,
    b1: f64,
    a1: f64,
    z: f64,
}

impl FirstOrder {
    /// First-order digital filter for `s/(s+p)` (`highpass`: pre-warped bilinear) or `p/(s+p)`
    /// (`!highpass`: 3-point magnitude-matched low-pass matching DC, `f_pole`, and Nyquist so
    /// high-frequency IEC 61672 poles do not suffer a bilinear zero at Nyquist).
    fn new(fs: f64, f_pole: f64, highpass: bool) -> Self {
        if highpass {
            let k = 2.0 * fs;
            let p = k * (std::f64::consts::PI * f_pole / fs).tan();
            let d = k + p;
            let a1 = (p - k) / d;
            Self { b0: k / d, b1: -k / d, a1, z: 0.0 }
        } else {
            let fnq = 0.5 * fs;
            let g_nyq_sq = 1.0 / (1.0 + (fnq / f_pole).powi(2));
            let g_nyq = g_nyq_sq.sqrt();
            // Match |H(0)|² = 1, |H(f_m)|² = 1/(1+(f_m/f_pole)²), and |H(fs/2)|² = g_nyq_sq
            // with f_m slightly above f_pole for minimax accuracy across 4–16 kHz (~±0.45 dB @ 48 kHz).
            let f_m = (f_pole * 1.12).min(fnq * 0.75);
            let g_m_sq = 1.0 / (1.0 + (f_m / f_pole).powi(2));
            let a1 = if f_m < fnq * 0.999 && g_m_sq > g_nyq_sq + 1e-6 && g_m_sq < 1.0 - 1e-6 {
                let sm = (std::f64::consts::PI * f_m / fs).sin().powi(2);
                let r = (sm * (g_m_sq - g_nyq_sq) / ((1.0 - sm) * (1.0 - g_m_sq))).sqrt();
                (r - 1.0) / (r + 1.0)
            } else {
                // Stable matched-Z pole fallback for low sample rates where Nyquist ≤ f_pole.
                -(-2.0 * std::f64::consts::PI * f_pole / fs).exp()
            };
            let b0 = 0.5 * ((1.0 + a1) + g_nyq * (1.0 - a1));
            let b1 = 0.5 * ((1.0 + a1) - g_nyq * (1.0 - a1));
            Self { b0, b1, a1, z: 0.0 }
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z;
        self.z = self.b1 * x - self.a1 * y;
        y
    }

    fn response(&self, w: f64) -> num_complex_like::C {
        use num_complex_like::C;
        let zi = C::expi(-w);
        C::new(self.b0, 0.0).add(C::new(self.b1, 0.0).mul(zi)).div(C::new(1.0, 0.0).add(C::new(self.a1, 0.0).mul(zi)))
    }
}

/// Tiny complex helper (keeps this module free of extra dependencies).
mod num_complex_like {
    #[derive(Clone, Copy)]
    pub struct C(pub f64, pub f64);
    impl C {
        pub fn new(r: f64, i: f64) -> Self {
            C(r, i)
        }
        pub fn expi(w: f64) -> Self {
            C(w.cos(), w.sin())
        }
        pub fn add(self, o: C) -> C {
            C(self.0 + o.0, self.1 + o.1)
        }
        pub fn mul(self, o: C) -> C {
            C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
        }
        pub fn div(self, o: C) -> C {
            let d = o.0 * o.0 + o.1 * o.1;
            C((self.0 * o.0 + self.1 * o.1) / d, (self.1 * o.0 - self.0 * o.1) / d)
        }
        pub fn norm(self) -> f64 {
            (self.0 * self.0 + self.1 * self.1).sqrt()
        }
    }
}

/// Streaming A/C/Z weighting filter, normalized to 0 dB at 1 kHz.
#[derive(Clone, Debug)]
pub struct WeightingFilter {
    sections: Vec<FirstOrder>,
    gain: f64,
}

impl WeightingFilter {
    // IEC 61672 pole frequencies, Hz.
    const F1: f64 = 20.598_997;
    const F2: f64 = 107.652_65;
    const F3: f64 = 737.862_23;
    const F4: f64 = 12_194.217;

    pub fn new(weighting: Weighting, fs: f64) -> Self {
        let hp = |f| FirstOrder::new(fs, f, true);
        let lp = |f: f64| FirstOrder::new(fs, f, false);
        let sections = match weighting {
            Weighting::Z => Vec::new(),
            Weighting::A => vec![hp(Self::F1), hp(Self::F1), hp(Self::F2), hp(Self::F3), lp(Self::F4), lp(Self::F4)],
            Weighting::C => vec![hp(Self::F1), hp(Self::F1), lp(Self::F4), lp(Self::F4)],
        };
        let mut f = Self { sections, gain: 1.0 };
        f.gain = 1.0 / f.magnitude(1000.0, fs).max(1e-12);
        f
    }

    /// Linear magnitude at `freq` (before normalization gain is applied: × `gain`).
    fn magnitude(&self, freq: f64, fs: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq / fs;
        self.sections.iter().map(|s| s.response(w).norm()).product::<f64>() * self.gain
    }

    /// Weighting in dB at `freq` (for tests / display).
    pub fn response_db(&self, freq: f64, fs: f64) -> f64 {
        lin_to_db(self.magnitude(freq, fs))
    }

    #[inline]
    pub fn tick(&mut self, x: f64) -> f64 {
        let mut y = x;
        for s in &mut self.sections {
            y = s.tick(y);
        }
        y * self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighting_matches_iec_table() {
        let fs = 48_000.0;
        let a = WeightingFilter::new(Weighting::A, fs);
        let c = WeightingFilter::new(Weighting::C, fs);
        // (freq, A, C) from IEC 61672-1, including high-frequency band near 12.2 kHz poles.
        for (f, wa, wc, tol) in [
            (31.5, -39.4, -3.0, 0.3),
            (100.0, -19.1, -0.3, 0.3),
            (1000.0, 0.0, 0.0, 0.05),
            (4000.0, 1.0, -0.8, 0.3),
            (8000.0, -1.1, -3.0, 0.5),
            (12_500.0, -4.3, -6.2, 0.4),
            (16_000.0, -6.6, -8.5, 0.6),
        ] {
            assert!((a.response_db(f, fs) - wa).abs() < tol, "A {f}: {} vs {wa}", a.response_db(f, fs));
            assert!((c.response_db(f, fs) - wc).abs() < tol, "C {f}: {} vs {wc}", c.response_db(f, fs));
        }
        // Streaming: a 100 Hz sine is attenuated ≈ 19 dB by A-weighting.
        let mut fa = WeightingFilter::new(Weighting::A, fs);
        let n = 48_000;
        let mut acc = 0.0;
        for i in 0..n {
            let y = fa.tick((2.0 * std::f64::consts::PI * 100.0 * i as f64 / fs).sin());
            if i > n / 2 {
                acc += y * y;
            }
        }
        let rms_db = 10.0 * (acc / (n / 2 - 1) as f64).log10();
        assert!((rms_db - (-3.01 - 19.1)).abs() < 0.5, "{rms_db}");
    }

    #[test]
    fn spl_conversion() {
        // Matches REW 5.31.3's default UMIK-1 setup: Sens Factor −2.455 dB gives
        // full scale = 126.45 dB SPL, i.e. 94 dB SPL reads 3.01 dB below −29.44 dBFS.
        let k = spl_offset_from_sens_factor(-2.455);
        assert!((k - 126.455).abs() < 1e-9);
        assert!((dbfs_to_spl(-29.44 - 3.01, k) - 94.0).abs() < 0.01);
        // Measured with that mic: −85.5 dBFS (C-weighted) in a quiet room, REW showed 41.0 dB(C).
        assert!((dbfs_to_spl(-85.5, k) - 41.0).abs() < 0.1);
        // A user calibration reproduces the reference reading.
        let user = spl_offset_from_reference(-60.0, 52.5);
        assert!((dbfs_to_spl(-60.0, user) - 52.5).abs() < 1e-12);
    }

    #[test]
    fn noise_rms_matches_target() {
        let p = noise_program(48_000, 1, -20.0, 2.0, 7);
        let r = &p.routes[0];
        let seg = &p.signal[r.start + 4800..r.end - 4800];
        let rms = (seg.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / seg.len() as f64).sqrt();
        let expect = db_to_lin(-20.0) / std::f64::consts::SQRT_2;
        assert!((lin_to_db(rms) - lin_to_db(expect)).abs() < 0.5);
    }

    #[test]
    fn verdicts() {
        let quiet = vec![0.0001f32; 48_000];
        assert_eq!(assess_level(&quiet, 48_000.0).verdict, LevelVerdict::TooQuiet);
        let good: Vec<f32> = (0..48_000).map(|i| 0.02 * ((i as f32) * 0.1).sin()).collect();
        assert_eq!(assess_level(&good, 48_000.0).verdict, LevelVerdict::Good);
        let clip = vec![1.0f32; 48_000];
        assert_eq!(assess_level(&clip, 48_000.0).verdict, LevelVerdict::Clipping);
    }
}
