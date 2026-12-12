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
use crate::room::{Geometry, ModalModel, Point3, RoomDims, RoomPlane, RoomPlaneKind, WallSegment};
use crate::sum::Xover;
use crate::{db_to_lin, SPEED_OF_SOUND};
use rustfft::num_complex::Complex64;
use std::collections::BTreeMap;
use std::f64::consts::{PI, SQRT_2};

/// Minimum length of every simulated impulse response, s (extended automatically for long RT60).
pub const IR_SECONDS: f64 = 0.6;
/// Modal / image-source crossover, Hz.
const SPLIT_HZ: f64 = 250.0;

/// Impulse response length for `room`, s (at least [`IR_SECONDS`], extended for reverberant rooms).
pub fn ir_seconds_for(room: &SimRoom) -> f64 {
    IR_SECONDS.max(1.5 * room.rt60_lf_s.max(room.rt60_hf_s)).clamp(IR_SECONDS, 2.0)
}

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

/// A subwoofer automatically fed from a stereo L/R output through a hardware crossover
/// (e.g., subwoofer line-in/high-level pass-through, 2.1 amp, or stereo bass management).
#[derive(Clone, Debug, PartialEq)]
pub struct SharedSubSim {
    pub speaker: SimSpeaker,
    /// Hardware crossover frequency, Hz (LR4 low-pass on the sub, and LR4 high-pass on L/R
    /// mains when `highpass_mains` is true).
    pub crossover_hz: f64,
    /// Whether the hardware also high-passes the L/R mains at `crossover_hz`.
    pub highpass_mains: bool,
    /// Extra delay on the subwoofer (electronic/DSP/phase offset), seconds.
    pub delay_s: f64,
    /// Polarity inverted (180°).
    pub invert: bool,
    /// Summing gain from each stereo channel into the mono sub (typically 0.5).
    pub sum_gain: f64,
    /// Temporarily muted / volume turned down (for two-pass mains-only capture).
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SimRoom {
    pub dims: RoomDims,
    pub mic: Point3,
    pub speakers: Vec<SimSpeaker>,
    /// Optional subwoofer fed automatically by summing channels 0 and 1 through a hardware
    /// crossover (stereo 2.1 without a dedicated sub output channel).
    pub shared_sub: Option<SharedSubSim>,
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
        let dims = RoomDims::new(4.6, 6.0, 2.6);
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
            shared_sub: None,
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

    /// A stereo (2-channel) room whose subwoofer is automatically fed by summing L and R
    /// through an 80 Hz hardware LR4 crossover (no dedicated sub output channel).
    pub fn stereo_shared_sub(seed: u64) -> Self {
        let mut room = Self::with_roles(&[Role::Left, Role::Right], seed);
        let mut rng = Rng::new(seed ^ 0x50B2);
        let (p, _) = home(Role::Sub, &room.dims, &room.mic);
        let pos = room.dims.clamp(Point3::new(p.x + rng.range(-0.25, 0.25), p.y + rng.range(-0.2, 0.25), p.z), 0.2);
        room.shared_sub = Some(SharedSubSim {
            speaker: SimSpeaker { pos, aim: room.mic, gain_db: 1.5, low_cut_hz: 22.0, sub: true },
            crossover_hz: 80.0,
            highpass_mains: true,
            delay_s: 0.0035,
            invert: false,
            sum_gain: 0.5,
            muted: false,
        });
        room
    }

    /// The geometry as the app would describe it (seat = the mic position).
    pub fn geometry(&self) -> Geometry {
        let mut speakers: BTreeMap<usize, Point3> = self.speakers.iter().enumerate().map(|(i, s)| (i, s.pos)).collect();
        if let Some(ss) = &self.shared_sub {
            speakers.insert(self.speakers.len(), ss.speaker.pos);
        }
        Geometry { room: self.dims, listener: self.mic, speakers }
    }

    /// Move speaker `ch` by a random 10–40 cm step (inside the room, still aimed at its target).
    pub fn nudge(&mut self, ch: usize, rng: &mut Rng) {
        let dims = self.dims;
        let target = if ch == self.speakers.len() {
            self.shared_sub.as_mut().map(|ss| &mut ss.speaker)
        } else {
            self.speakers.get_mut(ch)
        };
        if let Some(s) = target {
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
/// Omnidirectional at ≤200 Hz (inverse −6 dB half-angle = 0), narrowing smoothly to a 50°
/// half-angle at 12 kHz (realistic two-way baffle-step / beaming progression: DI 0 → 9 dB).
pub fn directivity(f: f64, theta: f64) -> f64 {
    let t = ((f / 200.0).log2() / (12_000.0f64 / 200.0).log2()).clamp(0.0, 1.0);
    let inv_half = t / 50.0_f64.to_radians();
    let db = (-6.0 * (theta * inv_half).powi(2)).max(-25.0);
    db_to_lin(db)
}

/// Exact directivity factor Q of [`directivity`] at `f`: `2 / ∫₀^π |D(f, θ)|² sin(θ) dθ`.
pub fn directivity_q(f: f64) -> f64 {
    const N: usize = 128;
    let dth = PI / N as f64;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..N {
        let th = (i as f64 + 0.5) * dth;
        let w = th.sin();
        let g = directivity(f, th);
        num += w;
        den += g * g * w;
    }
    num / den.max(1e-12)
}

/// 2nd-order Butterworth high-pass transfer function at `f` with −3 dB cutoff `fc`.
#[inline]
fn bw2_highpass(f: f64, fc: f64) -> Complex64 {
    if f <= 0.0 || fc <= 0.0 {
        return Complex64::new(0.0, 0.0);
    }
    let s = Complex64::new(0.0, f / fc);
    (s * s) / (s * s + s * SQRT_2 + 1.0)
}

/// Image coordinate along one axis: index `a` (|a| reflections).
fn image_coord(a: i32, x: f64, l: f64) -> f64 {
    if a.rem_euclid(2) == 0 {
        a as f64 * l + x
    } else {
        (a + 1) as f64 * l - x
    }
}

/// One bounded surface facet of a room (vertical wall segment, floor, or ceiling plane).
#[derive(Clone, Copy)]
enum SimFacet {
    Wall(WallSegment, RoomPlane),
    Floor(RoomPlane),
    Ceiling(RoomPlane),
}

impl SimFacet {
    #[inline]
    fn plane(&self) -> RoomPlane {
        match *self {
            SimFacet::Wall(_, pl) | SimFacet::Floor(pl) | SimFacet::Ceiling(pl) => pl,
        }
    }

    /// True if `p` lies on this bounded facet of `dims`.
    fn contains(&self, dims: &RoomDims, ceiling_planes: &[RoomPlane], p: [f64; 3]) -> bool {
        match *self {
            SimFacet::Wall(seg, _) => {
                let (lo, hi) = seg.span();
                let along = if seg.is_constant_x() { p[1] } else { p[0] };
                along >= lo - 1e-5
                    && along <= hi + 1e-5
                    && p[2] >= -1e-5
                    && p[2] <= dims.ceiling_height_at(p[0], p[1]) + 1e-5
            }
            SimFacet::Floor(_) => dims.contains_xy(p[0], p[1]),
            SimFacet::Ceiling(_) => {
                dims.contains_xy(p[0], p[1]) && ceiling_planes.iter().all(|other| other.signed_dist(p) >= -1e-5)
            }
        }
    }
}

/// Valid non-convex polyhedron image sources up to `max_order` reflections (Borish 1984).
/// Works accurately for convex and concave (L/U) footprints and multi-plane ceilings.
/// Returns `(image_pos, emission_dir_in_speaker_frame, order)` for every visible path to `mic`.
fn polyhedron_images(dims: &RoomDims, src: Point3, mic: Point3, max_order: u32) -> Vec<(Point3, [f64; 3], u32)> {
    let s = [src.x, src.y, src.z];
    let r = [mic.x, mic.y, mic.z];
    let ceiling_planes = dims.ceiling_planes();
    let mut facets: Vec<SimFacet> = dims.wall_segments().into_iter().map(|w| SimFacet::Wall(w, w.to_plane())).collect();
    facets.push(SimFacet::Floor(RoomPlane { normal: [0.0, 0.0, 1.0], offset: 0.0, kind: RoomPlaneKind::Floor }));
    for &cp in &ceiling_planes {
        facets.push(SimFacet::Ceiling(cp));
    }

    let mut out = Vec::new();
    // Order 0: direct sound (when unoccluded by an inner corner).
    if !dims.segment_blocked_2d(s[0], s[1], r[0], r[1]) {
        let d0 = [r[0] - s[0], r[1] - s[1], r[2] - s[2]];
        let len0 = (d0[0] * d0[0] + d0[1] * d0[1] + d0[2] * d0[2]).sqrt().max(1e-9);
        out.push((src, [d0[0] / len0, d0[1] / len0, d0[2] / len0], 0));
    }

    // Back-trace visibility from `r` through the reflection sequence `chain` (newest facet last).
    fn visible_and_dir(
        dims: &RoomDims,
        ceiling_planes: &[RoomPlane],
        s: [f64; 3],
        r: [f64; 3],
        facets: &[SimFacet],
        chain: &[(usize, [f64; 3])],
    ) -> Option<[f64; 3]> {
        let mut cur = r;
        let last_img = chain.last()?.1;
        let d = [r[0] - last_img[0], r[1] - last_img[1], r[2] - last_img[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-9);
        let mut u = [d[0] / len, d[1] / len, d[2] / len];
        for &(fidx, img) in chain.iter().rev() {
            let facet = facets[fidx];
            let pl = facet.plane();
            let seg = [cur[0] - img[0], cur[1] - img[1], cur[2] - img[2]];
            let denom = pl.normal[0] * seg[0] + pl.normal[1] * seg[1] + pl.normal[2] * seg[2];
            // Strictly front-facing intersection: `img` lies behind the plane, `cur` in front.
            if denom <= 1e-12 || pl.signed_dist(img) >= -1e-9 {
                return None;
            }
            let t = -pl.signed_dist(img) / denom;
            if t <= 1e-6 || t >= 1.0 - 1e-6 {
                return None;
            }
            let hit = [img[0] + t * seg[0], img[1] + t * seg[1], img[2] + t * seg[2]];
            if !facet.contains(dims, ceiling_planes, hit) {
                return None;
            }
            if dims.segment_blocked_2d(cur[0], cur[1], hit[0], hit[1]) {
                return None;
            }
            u = pl.reflect_dir(u);
            cur = hit;
        }
        if dims.segment_blocked_2d(s[0], s[1], cur[0], cur[1]) {
            return None;
        }
        Some(u)
    }

    struct BorishCtx<'a> {
        dims: &'a RoomDims,
        ceiling_planes: &'a [RoomPlane],
        s: [f64; 3],
        r: [f64; 3],
        facets: &'a [SimFacet],
        max_order: u32,
        chain: Vec<(usize, [f64; 3])>,
        out: Vec<(Point3, [f64; 3], u32)>,
    }

    fn recurse(ctx: &mut BorishCtx<'_>, cur_img: [f64; 3], last_facet: Option<usize>, order: u32) {
        if order > ctx.max_order {
            return;
        }
        for (fi, facet) in ctx.facets.iter().enumerate() {
            if Some(fi) == last_facet {
                continue;
            }
            let pl = facet.plane();
            // Borish front-face pruning: only reflect virtual sources on the inward side of `facet`.
            if pl.signed_dist(cur_img) <= 1e-6 {
                continue;
            }
            let next_img = pl.reflect_point(cur_img);
            ctx.chain.push((fi, next_img));
            if let Some(u) = visible_and_dir(ctx.dims, ctx.ceiling_planes, ctx.s, ctx.r, ctx.facets, &ctx.chain) {
                ctx.out.push((Point3::new(next_img[0], next_img[1], next_img[2]), u, order));
            }
            if order < ctx.max_order {
                recurse(ctx, next_img, Some(fi), order + 1);
            }
            ctx.chain.pop();
        }
    }

    let mut ctx = BorishCtx {
        dims,
        ceiling_planes: &ceiling_planes,
        s,
        r,
        facets: &facets,
        max_order,
        chain: Vec::with_capacity(max_order as usize),
        out,
    };
    recurse(&mut ctx, s, None, 1);
    ctx.out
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
    let ir_seconds = ir_seconds_for(room);
    let n = 65_536usize.max(((ir_seconds + 1.0) * fs).ceil() as usize).next_power_of_two();
    let df = fs / n as f64;
    let bins = n / 2 + 1;
    let mut h = vec![Complex64::new(0.0, 0.0); bins];

    // Low frequencies: modal sum (skip k = 0 because the speaker's HPF is identically 0 at DC,
    // which analytically cancels the (0,0,0) room-compliance 1/ω pole and avoids wrap-around).
    let modal_fmax = if room.dims.is_flat() && room.dims.is_rectangular() {
        3.0 * SPLIT_HZ
    } else if !room.dims.is_flat() && !room.dims.is_rectangular() {
        1.6 * SPLIT_HZ
    } else {
        2.0 * SPLIT_HZ
    };
    let modal = ModalModel::new(room.dims, modal_fmax, room.rt60_lf_s, c);
    let kmax = ((4.0 * SPLIT_HZ) / df).ceil() as usize;
    let k_end = kmax.min(bins - 1);
    let freqs: Vec<f64> = (1..=k_end).map(|k| k as f64 * df).collect();
    let lo = modal.transfer(&modal.shapes(&sp.pos), &modal.shapes(mic), &freqs);
    for (idx, v) in lo.into_iter().enumerate() {
        let k = idx + 1;
        h[k] += v * Xover::LowPass(SPLIT_HZ).response(freqs[idx]);
    }

    // Higher frequencies: image sources up to third order (second order for complex rooms).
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
    let mut add_image = |img: Point3, u: [f64; 3], order: u32| {
        let r = img.dist(mic).max(0.05);
        let cos_t = (u[0] * axis[0] + u[1] * axis[1] + u[2] * axis[2]).clamp(-1.0, 1.0);
        let theta = cos_t.acos();
        let tau = r / c;
        for k in kmin.max(1)..bins {
            let f = k as f64 * df;
            let d = if sp.sub { 1.0 } else { directivity(f, theta) };
            let g = betas[k].powi(order as i32) * d / r * taper[k];
            h[k] += hp[k] * Complex64::from_polar(g, -2.0 * PI * f * tau);
        }
    };
    let max_ord = if dims.is_flat() && dims.is_rectangular() {
        let room_h = dims.mean_height();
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
                        image_coord(cc, sp.pos.z, room_h),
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
                    add_image(img, u, order);
                }
            }
        }
        3u32
    } else {
        let max_ord = if dims.wall_segments().len() + dims.ceiling_planes().len() > 8 { 2 } else { 3 };
        for (img, u, order) in polyhedron_images(&dims, sp.pos, *mic, max_ord) {
            add_image(img, u, order);
        }
        max_ord
    };

    // Apply the speaker's own low-frequency HPF (and sub LPF) in the frequency domain before IFFT
    // so the (0,0,0) room-compliance 1/ω pole is canceled analytically at DC (no t = 0 wrap-around).
    h[0] = Complex64::new(0.0, 0.0);
    for (k, bin) in h.iter_mut().enumerate().skip(1) {
        let f = k as f64 * df;
        let mut filt = bw2_highpass(f, sp.low_cut_hz);
        if sp.sub {
            filt *= Xover::LowPass(140.0).response(f);
        }
        *bin *= filt;
    }

    let mut ir = irfft(h, n);
    ir.truncate((ir_seconds * fs) as usize);

    // Late diffuse tail (mid/high frequencies; the modal part already decays on its own).
    if !sp.sub {
        let direct = sp.pos.dist(mic);
        let s = dims.surface();
        let mfp = 4.0 * dims.volume() / s.max(1e-6);
        let t_start = (direct / c + 0.012).max((max_ord as f64 * 0.75 * mfp) / c);
        let spk_hpf = Biquad::highpass(fs, sp.low_cut_hz, 0.707);
        for (band, f_c, rt) in
            [((SPLIT_HZ, 2_000.0f64), 700.0, room.rt60_at(700.0)), ((2_000.0, 16_000.0), 4_000.0, room.rt60_hf_s)]
        {
            let alpha = 1.0 - room.beta_at(f_c).powi(2);
            let r_const = s * alpha / (1.0 - alpha);
            let q = directivity_q(f_c);
            // Fraction of total reverberant energy remaining above image order `max_ord` is (1 - α)^K.
            let rem_frac = (1.0 - alpha).powi(max_ord as i32);
            let p2 = rem_frac * 16.0 * PI / (q * r_const);
            let tau = rt / 6.91;
            let mut tail = vec![0.0; ir.len()];
            let mut env_e = 0.0;
            for (i, v) in tail.iter_mut().enumerate() {
                let t = i as f64 / fs - t_start;
                if t >= 0.0 {
                    let env = (-t / tau).exp() * (t / 0.02).min(1.0);
                    env_e += env * env;
                    *v = rng.gaussian() * env;
                }
            }
            let hpf = Biquad::highpass(fs, band.0, 0.707);
            let lpf = Biquad::lowpass(fs, band.1.min(0.45 * fs), 0.707);
            hpf.process(&mut tail);
            lpf.process(&mut tail);
            spk_hpf.process(&mut tail);
            // Parseval: white noise modulated by `env` has flat PSD E[|T[k]|²] = Σ env[n]² = env_e
            // at every bin, and a unit-gain passband filter preserves that exact in-band PSD.
            let g = if env_e > 1e-12 { (p2 / env_e).sqrt() } else { 0.0 };
            for (v, t) in ir.iter_mut().zip(&tail) {
                *v += g * t;
            }
        }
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

/// Apply a complex frequency-domain filter (e.g. hardware LR4 crossover + delay/polarity) to
/// an impulse response, padding so the causal tail does not wrap around.
fn filter_ir(ir: &[f64], fs: f64, xover: Xover, delay_s: f64, invert: bool) -> Vec<f64> {
    let extra = (delay_s.max(0.0) * fs).ceil() as usize;
    let out_len = ir.len() + extra;
    let n = (out_len * 2).next_power_of_two().max(4096);
    let mut spec = crate::fft::rfft(ir, n);
    let df = fs / n as f64;
    let sign = if invert { -1.0 } else { 1.0 };
    for (k, v) in spec.iter_mut().enumerate() {
        let f = k as f64 * df;
        let phase = -2.0 * PI * f * delay_s;
        *v *= xover.response(f) * Complex64::from_polar(sign, phase);
    }
    let mut out = irfft(spec, n);
    out.truncate(out_len);
    out
}

/// Simulate what the mic records while `program` plays (mono, at `room.input_rate`).
pub fn simulate_recording(program: &Program, room: &SimRoom) -> Vec<f32> {
    let fs = program.fs as f64;
    let mut rng = Rng::new(room.seed ^ 0x5EED);
    let extra_sub = room.shared_sub.as_ref().map_or(0, |ss| (ss.delay_s.max(0.0) * fs).ceil() as usize);
    let ir_len = (ir_seconds_for(room) * fs) as usize + extra_sub;
    let mut y = vec![0.0; program.len() + ir_len];
    let mut stereo_sum: Option<Vec<f64>> = None;
    for (ch, sp) in room.speakers.iter().enumerate() {
        let x = program.channel_signal(ch);
        if x.iter().all(|v| *v == 0.0) {
            continue;
        }
        if let Some(ss) = &room.shared_sub {
            if !ss.muted && ch < 2 {
                let acc = stereo_sum.get_or_insert_with(|| vec![0.0; program.len()]);
                for (a, &v) in acc.iter_mut().zip(&x) {
                    *a += ss.sum_gain * v;
                }
            }
        }
        let mut ir = speaker_ir(sp, room, fs);
        if let Some(ss) = &room.shared_sub {
            if ss.highpass_mains && ch < 2 && !sp.sub {
                ir = filter_ir(&ir, fs, Xover::HighPass(ss.crossover_hz), 0.0, false);
            }
        }
        for (acc, v) in y.iter_mut().zip(fft_convolve(&x, &ir)) {
            *acc += v;
        }
    }
    if let (Some(ss), Some(x_sub)) = (&room.shared_sub, stereo_sum) {
        if !ss.muted && x_sub.iter().any(|&v| v != 0.0) {
            let base_ir = speaker_ir(&ss.speaker, room, fs);
            let sub_ir = filter_ir(&base_ir, fs, Xover::LowPass(ss.crossover_hz), ss.delay_s, ss.invert);
            for (acc, v) in y.iter_mut().zip(fft_convolve(&x_sub, &sub_ir)) {
                *acc += v;
            }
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

    #[test]
    fn slanted_sim_room_has_accurate_direct_arrival_and_valid_ir() {
        use crate::room::SlopeWall;
        let mut room = SimRoom::typical(2, 11);
        room.dims = RoomDims::slanted(4.6, 6.0, 1.8, 3.4, SlopeWall::Back);
        let fs = 48_000.0;
        let sp = &room.speakers[0];
        let ir = speaker_ir(sp, &room, fs);
        assert!(ir.iter().all(|x| x.is_finite()));
        let d = sp.pos.dist(&room.mic);
        let expect = d / room.speed_of_sound * fs;
        let (i, v) = ir.iter().enumerate().fold((0, 0.0f64), |a, (i, v)| if v.abs() > a.1 { (i, v.abs()) } else { a });
        assert!((i as f64 - expect).abs() < 3.0, "slanted peak {i} vs {expect}");
        let want = db_to_lin(room.gain_db + sp.gain_db) / d;
        assert!((v / want - 1.0).abs() < 0.35, "{v} vs {want}");
    }

    #[test]
    fn l_shape_and_double_gable_sim_rooms_produce_valid_ir() {
        use crate::room::{CutoutCorner, Footprint};
        let fs = 48_000.0;
        let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 2.0,
            cut_length: 2.5,
        });
        let attic = RoomDims::double_gable(4.8, 6.0, 1.4, 3.0, 1.2);
        for dims in [l_room, attic] {
            let mut room = SimRoom::typical(2, 13);
            room.dims = dims;
            room.mic = dims.clamp(Point3::new(1.8, 2.8, 1.1), 0.1);
            room.speakers[0].pos = dims.clamp(Point3::new(1.0, 1.0, 1.0), 0.1);
            room.speakers[0].aim = room.mic;
            let sp = &room.speakers[0];
            let ir = speaker_ir(sp, &room, fs);
            assert!(ir.iter().all(|x| x.is_finite()));
            let d = sp.pos.dist(&room.mic);
            let expect = d / room.speed_of_sound * fs;
            let (i, v) =
                ir.iter().enumerate().fold((0, 0.0f64), |a, (i, v)| if v.abs() > a.1 { (i, v.abs()) } else { a });
            assert!((i as f64 - expect).abs() < 3.0, "{dims:?}: peak {i} vs {expect}");
            let want = db_to_lin(room.gain_db + sp.gain_db) / d;
            assert!((v / want - 1.0).abs() < 0.35, "{dims:?}: {v} vs {want}");
        }
    }

    #[test]
    fn directivity_is_omni_in_bass_and_matches_directivity_q() {
        // Below 200 Hz the speaker must radiate omnidirectionally (Q = 1.0, DI = 0 dB).
        for f in [60.0, 125.0, 200.0] {
            assert!((directivity(f, PI) - 1.0).abs() < 1e-12, "f={f} rear={}", directivity(f, PI));
            assert!((directivity_q(f) - 1.0).abs() < 1e-6, "f={f} Q={}", directivity_q(f));
        }
        // High-frequency Q grows monotonically and matches high-resolution spherical integration.
        let mut prev_q = 1.0;
        for f in [500.0, 1000.0, 2000.0, 4000.0, 8000.0, 12_000.0] {
            let q = directivity_q(f);
            assert!(q > prev_q, "Q should grow with frequency at {f}: {q} vs {prev_q}");
            prev_q = q;
            let n = 2000usize;
            let dth = PI / n as f64;
            let mean: f64 = (0..n)
                .map(|i| 0.5 * directivity(f, (i as f64 + 0.5) * dth).powi(2) * ((i as f64 + 0.5) * dth).sin() * dth)
                .sum();
            let q_ref = 1.0 / mean;
            assert!((q / q_ref - 1.0).abs() < 1e-3, "f={f}: Q={q} vs ref={q_ref}");
        }
    }

    #[test]
    fn ir_has_no_pre_arrival_dc_transient_and_balanced_mid_high_diffuse_energy() {
        let mut room = SimRoom::typical(2, 7);
        room.gain_db = 0.0;
        room.speakers[0].gain_db = 0.0;
        let fs = 48_000.0;
        let sp = &room.speakers[0];
        let ir = speaker_ir(sp, &room, fs);
        let d = sp.pos.dist(&room.mic);
        let n_dir = (d / room.speed_of_sound * fs).round() as usize;
        // Pre-arrival samples well before direct sound must not contain a t=0 DC-pole impulse.
        let pre_peak = ir[..n_dir.saturating_sub(40)].iter().map(|v| v.abs()).fold(0.0, f64::max);
        let direct_est = 1.0 / d;
        assert!(
            pre_peak < 1e-2 * direct_est,
            "pre-arrival transient too large: {pre_peak} ({:.1} dB re direct)",
            20.0 * (pre_peak / direct_est).log10()
        );
        // Mid-band (500-1500 Hz) and high-band (3000-8000 Hz) power must agree with direct + diffuse
        // statistical theory without a +6 dB mid-band shelf or 2 kHz cliff.
        let spec = crate::fft::rfft(&ir, 65_536);
        let df = fs / 65_536.0;
        let band_err_db = |lo: f64, hi: f64, fc: f64| {
            let k0 = (lo / df).ceil() as usize;
            let k1 = (hi / df).floor() as usize;
            let sim_p: f64 = spec[k0..=k1].iter().map(|v| v.norm_sqr()).sum::<f64>() / (k1 - k0 + 1) as f64;
            let alpha = 1.0 - room.beta_at(fc).powi(2);
            let r_const = room.dims.surface() * alpha / (1.0 - alpha);
            let theory_p = 1.0 / (d * d) + 16.0 * PI / (directivity_q(fc) * r_const);
            10.0 * (sim_p / theory_p).log10()
        };
        let mid_err = band_err_db(500.0, 1_500.0, 900.0);
        let hi_err = band_err_db(3_000.0, 8_000.0, 5_000.0);
        assert!(mid_err.abs() < 2.5, "mid-band diffuse energy error: {mid_err:+.2} dB");
        assert!(hi_err.abs() < 2.5, "high-band diffuse energy error: {hi_err:+.2} dB");
        assert!((mid_err - hi_err).abs() < 2.5, "mid/high step across 2 kHz: mid={mid_err:+.2}, hi={hi_err:+.2}");
    }
}
