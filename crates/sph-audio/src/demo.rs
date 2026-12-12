//! Demo devices: "play" the program into a physically simulated listening room.
//!
//! The room persists between runs like a real one: a speaker only moves when the app says the
//! user moved it ([`move_speakers`]), and the mic only moves between listening-area points
//! ([`set_mic_offset`]). So the whole workflow — compare positions, repeat a take, hold one
//! speaker and move another, measure the listening area, align a subwoofer — behaves as it
//! would at home, and the app can show the true geometry ([`geometry`]) for the room view.

use crate::devices::{demo_channels, DEMO_RATE, DEMO_STEREO_SUB_ID, DEMO_SURROUND_CHANNELS};
use crate::engine::{Capture, RunOptions};
use crate::AudioError;
use sph_core::channels::default_role;
use sph_core::plan::Program;
use sph_core::rng::Rng;
use sph_core::room::{Geometry, Point3};
use sph_core::sim::{simulate_recording, SharedSubSim, SimRoom};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

struct Scene {
    room: SimRoom,
    shared_sub: SharedSubSim,
    seat: Point3,
    runs: u64,
    rng: Rng,
}

static SCENE: Mutex<Option<Scene>> = Mutex::new(None);

fn with_scene<T>(f: impl FnOnce(&mut Scene) -> T) -> T {
    let mut guard = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    let scene = guard.get_or_insert_with(|| new_scene(0xD3E0_0001));
    f(scene)
}

fn new_scene(seed: u64) -> Scene {
    let n = DEMO_SURROUND_CHANNELS as usize;
    let roles: Vec<_> = (0..n).map(|ch| default_role(ch, n)).collect();
    let room = SimRoom::with_roles(&roles, seed);
    let shared_sub = SimRoom::stereo_shared_sub(seed).shared_sub.expect("shared sub");
    Scene { seat: room.mic, room, shared_sub, runs: 0, rng: Rng::new(seed ^ 0xA5A5) }
}

/// Start over with a freshly laid-out room.
pub fn reset(seed: u64) {
    let mut guard = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(new_scene(seed));
}

/// Mute or unmute the shared subwoofer of [`DEMO_STEREO_SUB_ID`] (used during two-pass stereo 2.1).
pub fn set_shared_sub_muted(muted: bool) {
    with_scene(|s| {
        s.shared_sub.muted = muted;
    });
}

/// The user moved these speakers: give each a random 10–40 cm step.
pub fn move_speakers(channels: &[usize]) {
    with_scene(|s| {
        for &ch in channels {
            let mut rng = s.rng.clone();
            s.room.nudge(ch, &mut rng);
            if ch == 2 {
                let dims = s.room.dims;
                let r = rng.range(0.10, 0.40);
                let a = rng.range(0.0, 2.0 * PI);
                let p = s.shared_sub.speaker.pos;
                s.shared_sub.speaker.pos = dims.clamp(Point3::new(p.x + r * a.cos(), p.y + r * a.sin(), p.z), 0.2);
            }
            s.rng = rng;
        }
    });
}

/// Put the mic `dx` to the right and `dy` behind the seat (listening-area points).
pub fn set_mic_offset(dx: f64, dy: f64) {
    with_scene(|s| {
        s.room.mic = s.room.dims.clamp(Point3 { x: s.seat.x + dx, y: s.seat.y + dy, z: s.seat.z }, 0.1);
    });
}

/// The simulated room's true geometry (seat = the main listening position).
pub fn geometry() -> Geometry {
    with_scene(|s| {
        let mut g = s.room.geometry();
        g.listener = s.seat;
        g
    })
}

/// The simulated room's true geometry for a specific demo output device.
pub fn geometry_for(output_id: &str) -> Geometry {
    if output_id == DEMO_STEREO_SUB_ID {
        with_scene(|s| {
            let mut speakers = BTreeMap::new();
            for (i, sp) in s.room.speakers.iter().take(2).enumerate() {
                speakers.insert(i, sp.pos);
            }
            speakers.insert(2, s.shared_sub.speaker.pos);
            Geometry { room: s.room.dims, listener: s.seat, speakers }
        })
    } else {
        geometry()
    }
}

pub(crate) fn run(
    program: &Program,
    output_id: &str,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
    options: &RunOptions,
) -> Result<Capture, AudioError> {
    if program.fs != DEMO_RATE {
        return Err(AudioError::Backend(format!("demo device runs at {DEMO_RATE} Hz")));
    }
    let channels = demo_channels(output_id) as usize;
    if let Some(max) = program.max_channel() {
        if max >= channels {
            return Err(AudioError::NotEnoughChannels { requested: max + 1, available: channels });
        }
    }
    let room = with_scene(|s| {
        s.runs += 1;
        let mut room = s.room.clone();
        room.speakers.truncate(channels);
        if output_id == DEMO_STEREO_SUB_ID {
            room.shared_sub = Some(s.shared_sub.clone());
        }
        // Every run has its own noise, latency and clock drift, like real hardware.
        let mut rng = Rng::new(0x5EED_0000 + s.runs);
        room.seed = s.runs;
        room.latency_s = rng.range(0.06, 0.25);
        room.drift_ppm = rng.range(-80.0, 80.0);
        room
    });

    let samples = simulate_recording(program, &room);

    // Pace playback so the UI flow (progress bar, level meter) looks like a real measurement:
    // real time for the level check, compressed for sweeps.
    let total_s = samples.len() as f64 / room.input_rate;
    let wall_s = if options.demo_realtime { total_s } else { (program.duration_s() / 6.0).clamp(0.5, 2.5) };
    let steps = ((wall_s / 0.03).ceil() as usize).max(1);
    let step = Duration::from_secs_f64(wall_s / steps as f64);
    let chunk = samples.len().div_ceil(steps);
    for (i, block) in samples.chunks(chunk.max(1)).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        if let Some(m) = &options.meter {
            // Meter only a slice per step when compressed, so the bar still moves naturally.
            let take =
                if options.demo_realtime { block.len() } else { block.len().min((room.input_rate * 0.03) as usize) };
            m.feed(block[..take].iter().copied(), room.input_rate);
        }
        progress((i + 1) as f32 / steps as f32 * 0.95);
        std::thread::sleep(step);
    }
    progress(1.0);
    Ok(Capture { samples, input_rate: room.input_rate, xruns: 0, overflowed: false })
}
