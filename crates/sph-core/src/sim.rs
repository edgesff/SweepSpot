//! A physical listening-room simulator.
//!
//! Used for the app's **Demo** devices (try the whole workflow without hardware) and for
//! end-to-end tests (known geometry, latency and clock drift in, compare what comes out).
//!
//! The room is a box with the speakers, the mic and absorption, and the response is built
//! from three physical models, each where it is valid:
//!
//! - **below ~250 Hz**: the modal sum of [`crate::room::ModalModel`] — room modes, boundary
//!   interference and their decay all emerge from geometry, so moving a speaker 30 cm changes
//!   the bass the way it does in a real room;
//! - **above**: image sources up to third order, with frequency-dependent wall absorption
//!   (Eyring) and speaker directivity (the beam narrows with frequency, so toe-in matters);
//! - **late reverberation**: a diffuse noise tail decaying with the mid/high RT60, at the level
//!   statistical room acoustics predicts for the speaker's directivity.
//!
//! The two parts are joined with a Linkwitz–Riley crossover in the frequency domain. On top:
//! speaker low-frequency roll-off (and a subwoofer's own low-pass), mic noise, system latency
//! and mic-vs-DAC clock drift.

use crate::channels::{default_role, Role};
use crate::fft::{fft_convolve, irfft};
use crate::filters::Biquad;
use crate::plan::Program;
use crate::resample::resample;
use crate::rng::Rng;
use crate::room::{Geometry, ModalModel, Point3, RoomDims};
use crate::sum::Xover;
use crate::{db_to_lin, SPEED_OF_SOUND};
use rustfft::num_complex::Complex64;
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// Length of every simulated impulse response, s.
pub const IR_SECONDS: f64 = 0.6;
/// Modal / image-source crossover, Hz.
const SPLIT_HZ: f64 = 250.0;

#[derive(Clone, Debug, PartialEq)]
pub struct SimSpeaker {
    pub pos: Point3,
    /// The point the speaker is aimed at (toe-in): usually the seat.
    pub aim: Point3,
    pub gain_db: f64,
    /// Low-frequency cutoff (−3 dB, 2nd order), Hz.
    pub low_cut_hz: f64,
    /// A subwoofer: omnidirectional, with its own low-pass.
    pub sub: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SimRoom {
    pub dims: RoomDims,
    pub mic: Point3,
    pub speakers: Vec<SimSpeaker>,
    /// Reverberation time below ~250 Hz and above ~2 kHz, s.
    pub rt60_lf_s: f64,
    pub rt60_hf_s: f64,
    pub latency_s: f64,
    /// Mic clock error relative to the DAC, ppm.
    pub drift_ppm: f64,
    pub noise_dbfs: f64,
    /// Nominal mic sample rate.
    pub input_rate: f64,
    /// Overall acoustic gain (speaker sensitivity × mic gain), dB.
    pub gain_db: f64,
    pub speed_of_sound: f64,
    pub seed: u64,
}

/// Where a speaker of `role` typically goes in the demo room (before jitter).
fn home(role: Role, dims: &RoomDims, seat: &Point3) -> (Point3, bool) {
    let w = dims.width;
    let cx = seat.x;
    match role {
        Role::Left => (Point3::new(cx - 1.05, 1.05, 1.0), false),
        Role::Right => (Point3::new(cx + 1.05, 1.05, 1.0), false),
        Role::Center => (Point3::new(cx, 0.85, 0.75), false),
        Role::Sub => (Point3::new(0.65, 0.45, 0.3), true),
        Role::SurroundLeft => (Point3::new(0.35, seat.y + 0.2, 1.2), false),
        Role::SurroundRight => (Point3::new(w - 0.35, seat.y + 0.2, 1.2), false),
        Role::RearLeft => (Point3::new(cx - 0.8, dims.length - 0.35, 1.2), false),
        Role::RearRight => (Point3::new(cx + 0.8, dims.length - 0.35, 1.2), false),
        Role::Other => (Point3::new(cx, 1.0, 1.0), false),
    }
}

impl SimRoom {
    /// A plausible living room (4.6 × 6.0 × 2.6 m) with `channels` speakers laid out by their
    /// default roles. `seed` jitters placement, latency and drift.
    pub fn typical(channels: usize, seed: u64) -> Self {
        let roles: Vec<Role> = (0..channels.max(1)).map(|ch| default_role(ch, channels.max(1))).collect();
        Self::with_roles(&roles, seed)
    }

    pub fn with_roles(roles: &[Role], seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let dims = RoomDims { width: 4.6, length: 6.0, height: 2.6 };
        let seat = Point3::new(2.3, 3.4, 1.1);
        let speakers = roles
            .iter()
            .map(|&role| {
                let (p, sub) = home(role, &dims, &seat);
                let j = if sub { 0.3 } else { 0.25 };
                let pos = dims.clamp(Point3::new(p.x + rng.range(-j, j), p.y + rng.range(-j, j), p.z), 0.2);
                SimSpeaker {
                    pos,
                    aim: seat,
                    gain_db: rng.range(-1.0, 1.0),
                    low_cut_hz: if sub { 22.0 } else { 48.0 },
                    sub,
                }
            })
            .collect();
        Self {
            dims,
            mic: seat,
            speakers,
            rt60_lf_s: 0.45,
            rt60_hf_s: 0.32,
            latency_s: rng.range(0.06, 0.25),
            drift_ppm: rng.range(-80.0, 80.0),
            noise_dbfs: -92.0,
            input_rate: 48_000.0,
            gain_db: -6.0,
            speed_of_sound: SPEED_OF_SOUND,
            seed,
        }
    }

    /// The geometry as the app would describe it (seat = the mic position).
    pub fn geometry(&self) -> Geometry {
        Geometry {
            room: self.dims,
            listener: self.mic,
            speakers: self.speakers.iter().enumerate().map(|(i, s)| (i, s.pos)).collect::<BTreeMap<_, _>>(),
        }
    }

    /// Move speaker `ch` by a random 10–40 cm step (inside the room, still aimed at its target).
    pub fn nudge(&mut self, ch: usize, rng: &mut Rng) {
        let dims = self.dims;
        if let Some(s) = self.speakers.get_mut(ch) {
            let r = rng.range(0.10, 0.40);
            let a = rng.range(0.0, 2.0 * PI);
            s.pos = dims.clamp(Point3::new(s.pos.x + r * a.cos(), s.pos.y + r * a.sin(), s.pos.z), 0.2);
        }
    }

    /// Reverberation time at `f` (log-interpolated between the LF and HF values).
    pub fn rt60_at(&self, f: f64) -> f64 {
        let t = ((f / SPLIT_HZ).log2() / (2_000.0f64 / SPLIT_HZ).log2()).clamp(0.0, 1.0);
        self.rt60_lf_s + t * (self.rt60_hf_s - self.rt60_lf_s)
    }

    /// Wall reflection factor (pressure) at `f`, from the Eyring absorption that gives the RT60.
    fn beta_at(&self, f: f64) -> f64 {
        let v = self.dims.volume();
        let s = self.dims.surface();
        let alpha = (1.0 - (-0.161 * v / (s * self.rt60_at(f))).exp()).clamp(0.02, 0.98);
        (1.0 - alpha).sqrt()
    }
}

/// Directivity gain (linear) at `f` for an angle `theta` off the speaker's axis.
/// The −6 dB half-angle narrows from 180° (omni) at 300 Hz to 50° at 12 kHz.
pub fn directivity(f: f64, theta: f64) -> f64 {
    let t = ((f / 300.0).log2() / (12_000.0f64 / 300.0).log2()).clamp(0.0, 1.0);
    let half = (180.0 + t * (50.0 - 180.0)).to_radians();
    let db = (-6.0 * (theta / half).powi(2)).max(-25.0);
    db_to_lin(db)
}

/// Approximate directivity factor Q of the speaker at `f` (for the diffuse-field level).
fn directivity_q(f: f64) -> f64 {
    let t = ((f / 300.0).log2() / (12_000.0f64 / 300.0).log2()).clamp(0.0, 1.0);
    db_to_lin(2.0 * (t * 9.0)) // DI 0 dB → 9 dB (power ratio)
}

/// Image coordinate along one axis: index `a` (|a| reflections).
fn image_coord(a: i32, x: f64, l: f64) -> f64 {
    if a.rem_euclid(2) == 0 {
        a as f64 * l + x
    } else {
        (a + 1) as f64 * l - x
    }
}

/// Impulse response of one simulated speaker at the mic ([`IR_SECONDS`] long, at `fs`).
pub fn speaker_ir(sp: &SimSpeaker, room: &SimRoom, fs: f64) -> Vec<f64> {
    speaker_ir_at(sp, room, &room.mic, fs)
}

/// Same, at an arbitrary receiver position.
///
/// Deterministic: the same geometry gives the same response (the diffuse tail's "random"
/// fine structure is seeded from the positions), as in a real room.
pub fn speaker_ir_at(sp: &SimSpeaker, room: &SimRoom, mic: &Point3, fs: f64) -> Vec<f64> {
    let mut rng = {
        let q = |v: f64| (v * 1000.0).round() as i64 as u64;
        let h = [sp.pos.x, sp.pos.y, sp.pos.z, mic.x, mic.y, mic.z, sp.aim.x, sp.aim.y]
            .iter()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, v| (h ^ q(*v)).wrapping_mul(0x0100_0000_01b3));
        Rng::new(h)
    };
    let c = room.speed_of_sound;
    let n = 65_536usize.max(((IR_SECONDS + 0.8) * fs).ceil() as usize).next_power_of_two();
    let df = fs / n as f64;
    let bins = n / 2 + 1;
    let mut h = vec![Complex64::new(0.0, 0.0); bins];

    // Low frequencies: modal sum.
    let modal = ModalModel::new(room.dims, 3.0 * SPLIT_HZ, room.rt60_lf_s, c);
    let kmax = ((4.0 * SPLIT_HZ) / df).ceil() as usize;
    let freqs: Vec<f64> = (0..=kmax.min(bins - 1)).map(|k| (k as f64 * df).max(df * 0.25)).collect();
    let lo = modal.transfer(&modal.shapes(&sp.pos), &modal.shapes(mic), &freqs);
    for (k, v) in lo.into_iter().enumerate() {
        h[k] += v * Xover::LowPass(SPLIT_HZ).response(freqs[k]);
    }

    // Higher frequencies: image sources up to third order.
    let dims = room.dims;
    let axis = {
        let d = Point3::new(sp.aim.x - sp.pos.x, sp.aim.y - sp.pos.y, sp.aim.z - sp.pos.z);
        let l = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt().max(1e-9);
        [d.x / l, d.y / l, d.z / l]
    };
    let kmin = ((SPLIT_HZ / 8.0) / df).floor() as usize;
    let hp: Vec<Complex64> = (0..bins).map(|k| Xover::HighPass(SPLIT_HZ).response((k as f64 * df).max(df))).collect();
    let betas: Vec<f64> = (0..bins).map(|k| room.beta_at((k as f64 * df).max(20.0))).collect();
    // Gentle band limit near Nyquist so exact frequency-domain delays do not ring.
    let taper: Vec<f64> = (0..bins)
        .map(|k| {
            let f = k as f64 * df;
            let (a, b) = (0.80 * fs / 2.0, 0.95 * fs / 2.0);
            if f <= a {
                1.0
            } else if f >= b {
                0.0
            } else {
                (0.5 * (1.0 + (PI * (f - a) / (b - a)).cos())).powi(1)
            }
        })
        .collect();
    for a in -3i32..=3 {
        for b in -3i32..=3 {
            for cc in -3i32..=3 {
                let order = a.unsigned_abs() + b.unsigned_abs() + cc.unsigned_abs();
                if order > 3 {
                    continue;
                }
                let img = Point3::new(
                    image_coord(a, sp.pos.x, dims.width),
                    image_coord(b, sp.pos.y, dims.length),
                    image_coord(cc, sp.pos.z, dims.height),
                );
                let r = img.dist(mic).max(0.05);
                // Emission direction in the real speaker's frame: un-mirror odd axes.
                let mut u = [(mic.x - img.x) / r, (mic.y - img.y) / r, (mic.z - img.z) / r];
                if a.rem_euclid(2) == 1 {
                    u[0] = -u[0];
                }
                if b.rem_euclid(2) == 1 {
                    u[1] = -u[1];
                }
                if cc.rem_euclid(2) == 1 {
                    u[2] = -u[2];
                }
                let cos_t = (u[0] * axis[0] + u[1] * axis[1] + u[2] * axis[2]).clamp(-1.0, 1.0);
                let theta = cos_t.acos();
                let tau = r / c;
                for k in kmin.max(1)..bins {
                    let f = k as f64 * df;
                    let d = if sp.sub { 1.0 } else { directivity(f, theta) };
                    let g = betas[k].powi(order as i32) * d / r * taper[k];
                    h[k] += hp[k] * Complex64::from_polar(g, -2.0 * PI * f * tau);
                }
            }
        }
    }
    let mut ir = irfft(h, n);
    ir.truncate((IR_SECONDS * fs) as usize);

    // Late diffuse tail (mid/high frequencies; the modal part already decays on its own).
    let direct = sp.pos.dist(mic);
    let t_start = direct / c + 0.012;
    let s = dims.surface();
    for (band, f_c, rt) in
        [((SPLIT_HZ, 2_000.0f64), 700.0, room.rt60_at(700.0)), ((2_000.0, 16_000.0), 4_000.0, room.rt60_hf_s)]
    {
        let alpha = 1.0 - room.beta_at(f_c).powi(2);
        let r_const = s * alpha / (1.0 - alpha);
        let q = if sp.sub { 1.0 } else { directivity_q(f_c) };
        // Images up to 3rd order already hold part of the reverberant energy: about half.
        let p2 = 0.5 * 16.0 * PI / (q * r_const);
        let tau = rt / 6.91;
        let mut tail = vec![0.0; ir.len()];
        for (i, v) in tail.iter_mut().enumerate() {
            let t = i as f64 / fs - t_start;
            if t >= 0.0 {
                let fade = (t / 0.02).min(1.0);
                *v = rng.gaussian() * (-t / tau).exp() * fade;
            }
        }
        let hpf = Biquad::highpass(fs, band.0, 0.707);
        let lpf = Biquad::lowpass(fs, band.1.min(0.45 * fs), 0.707);
        hpf.process(&mut tail);
        lpf.process(&mut tail);
        let bw_fraction = (band.1 - band.0) / (fs / 2.0);
        let g = (2.0 * p2 / (tau * fs) / bw_fraction).sqrt();
        for (v, t) in ir.iter_mut().zip(&tail) {
            *v += g * t * if sp.sub { 0.0 } else { 1.0 };
        }
    }

    // The speaker itself.
    Biquad::highpass(fs, sp.low_cut_hz, 0.707).process(&mut ir);
    if sp.sub {
        Biquad::lowpass(fs, 140.0, 0.707).process(&mut ir);
        Biquad::lowpass(fs, 140.0, 0.707).process(&mut ir);
    }
    // Fade out the last 40 ms.
    let len = ir.len();
    let fade = (0.04 * fs) as usize;
    for i in 0..fade.min(len) {
        let w = 0.5 * (1.0 + (PI * i as f64 / fade as f64).cos());
        ir[len - fade + i] *= w;
    }
    let gain = db_to_lin(room.gain_db + sp.gain_db);
    ir.iter_mut().for_each(|v| *v *= gain);
    ir
}

/// Simulate what the mic records while `program` plays (mono, at `room.input_rate`).
pub fn simulate_recording(program: &Program, room: &SimRoom) -> Vec<f32> {
    let fs = program.fs as f64;
    let mut rng = Rng::new(room.seed ^ 0x5EED);
    let ir_len = (IR_SECONDS * fs) as usize;
    let mut y = vec![0.0; program.len() + ir_len];
    for (ch, sp) in room.speakers.iter().enumerate() {
        let x = program.channel_signal(ch);
        if x.iter().all(|v| *v == 0.0) {
            continue;
        }
        let ir = speaker_ir(sp, room, fs);
        for (acc, v) in y.iter_mut().zip(fft_convolve(&x, &ir)) {
            *acc += v;
        }
    }
    // Mic samples at input_rate·(1+drift) "true" rate: output[m] = y(m · ratio).
    let ratio = fs / (room.input_rate * (1.0 + room.drift_ppm * 1e-6));
    let rec = resample(&y, ratio);
    let lat = (room.latency_s * room.input_rate) as usize;
    let noise = db_to_lin(room.noise_dbfs);
    let mut out = Vec::with_capacity(lat + rec.len());
    for _ in 0..lat {
        out.push((noise * rng.gaussian()) as f32);
    }
    for v in rec {
        out.push((v + noise * rng.gaussian()).clamp(-1.0, 1.0) as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::{log_grid, Spectrum};

    #[test]
    fn direct_sound_arrives_on_time_and_at_the_right_level() {
        let room = SimRoom::typical(2, 7);
        let fs = 48_000.0;
        let sp = &room.speakers[0];
        let ir = speaker_ir(sp, &room, fs);
        let d = sp.pos.dist(&room.mic);
        let expect = d / room.speed_of_sound * fs;
        let (i, v) = ir.iter().enumerate().fold((0, 0.0f64), |a, (i, v)| if v.abs() > a.1 { (i, v.abs()) } else { a });
        assert!((i as f64 - expect).abs() < 3.0, "peak {i} vs {expect}");
        let want = db_to_lin(room.gain_db + sp.gain_db) / d;
        assert!((v / want - 1.0).abs() < 0.35, "{v} vs {want}");
        assert!(ir.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn moving_a_speaker_changes_its_bass() {
        let mut room = SimRoom::typical(2, 3);
        let fs = 48_000.0;
        let g = log_grid(30.0, 200.0, 60);
        let curve = |room: &SimRoom| {
            let ir = speaker_ir(&room.speakers[0], room, fs);
            Spectrum::from_ir(&ir, fs, 32_768).smoothed_db(&g, 6.0, None)
        };
        let a = curve(&room);
        room.speakers[0].pos.y += 0.4;
        let b = curve(&room);
        let rms = (a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / g.len() as f64).sqrt();
        assert!(rms > 1.0, "bass barely changed: {rms}");
        // Treble barely depends on a 40 cm move except for the 1/r level.
        let hg = log_grid(2_000.0, 8_000.0, 30);
        let hi = |room: &SimRoom| {
            let ir = speaker_ir(&room.speakers[0], room, fs);
            let s = Spectrum::from_ir(&ir, fs, 32_768).smoothed_db(&hg, 1.0, None);
            s.iter().sum::<f64>() / s.len() as f64
        };
        let mut r2 = room.clone();
        r2.speakers[0].pos.y -= 0.4;
        assert!((hi(&room) - hi(&r2)).abs() < 4.0);
    }

    #[test]
    fn toe_in_changes_the_treble_not_the_bass() {
        let room = SimRoom::typical(2, 5);
        let fs = 48_000.0;
        let mut away = room.clone();
        let p = away.speakers[0].pos;
        away.speakers[0].aim = Point3::new(p.x - 3.0, p.y - 1.0, p.z); // aimed away from the seat
        let band = |room: &SimRoom, lo: f64, hi: f64| {
            let ir = speaker_ir(&room.speakers[0], room, fs);
            let g = log_grid(lo, hi, 20);
            let s = Spectrum::from_ir(&ir, fs, 32_768).smoothed_db(&g, 3.0, None);
            s.iter().sum::<f64>() / s.len() as f64
        };
        assert!(band(&room, 6_000.0, 12_000.0) - band(&away, 6_000.0, 12_000.0) > 3.0);
        assert!((band(&room, 40.0, 150.0) - band(&away, 40.0, 150.0)).abs() < 0.5);
    }
}
