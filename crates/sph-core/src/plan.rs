//! The output "program": what is played, when, and on which channel.
//!
//! One measurement is a single continuous playback/record session:
//!
//! ```text
//! | pre-roll | REF sweep | spk 2 sweep | spk 3 sweep | ... | REF sweep | tail |
//! ```
//!
//! The reference speaker is swept first and last. Its two arrivals give the clock-drift
//! between the playback DAC and the USB mic (which run on independent clocks) and anchor all
//! other arrival times. All delays are therefore *relative to the reference speaker* —
//! the same idea as REW's acoustic timing reference, without needing a loopback cable.
//! (As in REW, the reference must not be a subwoofer: timing needs high frequencies.)
//!
//! Because every speaker's impulse response lands on the same drift-corrected time axis, the
//! responses can later be *summed coherently* (see [`crate::sum`]): that is what the listener
//! hears when several speakers play the same bass.
//!
//! A *chain check* plan ([`MeasurementPlan::chain_check`]) adds probe sweeps of the reference
//! speaker at lower levels. A linear, time-invariant playback chain gives the same response
//! shape at every level; loudness compensation (Windows "Loudness Equalization", AV receiver
//! "Dynamic EQ"), compressors and limiters do not, and they would silently corrupt a placement
//! comparison whenever the volume changes between measurements.

use crate::db_to_lin;
use crate::sweep::{Sweep, SweepSpec};

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PlanError {
    #[error("select at least one speaker to measure")]
    NoSpeakers,
    #[error("speaker channel {0} is listed twice")]
    DuplicateChannel(usize),
}

/// Timing / level settings for a measurement run.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanSettings {
    pub sweep: SweepSpec,
    /// Sweep peak level in dBFS.
    pub level_dbfs: f64,
    /// Silence before the first sweep (lets devices settle).
    pub pre_roll_s: f64,
    /// Silence between consecutive sweeps.
    pub gap_s: f64,
    /// Silence after the last sweep (room decay).
    pub tail_s: f64,
}

impl Default for PlanSettings {
    fn default() -> Self {
        Self { sweep: SweepSpec::default(), level_dbfs: -15.0, pre_roll_s: 0.5, gap_s: 0.6, tail_s: 1.0 }
    }
}

/// A contiguous span of the program signal routed to one output channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub start: usize,
    pub end: usize,
    pub channel: usize,
}

/// A mono signal plus routing: at any sample, at most one channel plays.
/// This keeps multi-channel programs small and the audio callback trivial.
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub fs: u32,
    pub signal: Vec<f32>,
    /// Sorted, non-overlapping.
    pub routes: Vec<Route>,
}

impl Program {
    pub fn len(&self) -> usize {
        self.signal.len()
    }

    pub fn is_empty(&self) -> bool {
        self.signal.is_empty()
    }

    pub fn duration_s(&self) -> f64 {
        self.signal.len() as f64 / self.fs as f64
    }

    /// Highest channel index used (0-based).
    pub fn max_channel(&self) -> Option<usize> {
        self.routes.iter().map(|r| r.channel).max()
    }

    /// Sample to play at program position `pos`: `Some((channel, value))` or `None` for silence.
    /// `cursor` is a route index hint that only moves forward; start it at 0.
    #[inline]
    pub fn sample_at(&self, pos: usize, cursor: &mut usize) -> Option<(usize, f32)> {
        while *cursor < self.routes.len() && self.routes[*cursor].end <= pos {
            *cursor += 1;
        }
        let r = self.routes.get(*cursor)?;
        (r.start <= pos && pos < r.end).then(|| (r.channel, self.signal[pos]))
    }

    /// The full signal for one channel (zeros where another channel plays).
    pub fn channel_signal(&self, channel: usize) -> Vec<f64> {
        let mut x = vec![0.0; self.signal.len()];
        for r in self.routes.iter().filter(|r| r.channel == channel) {
            for (dst, src) in x[r.start..r.end].iter_mut().zip(&self.signal[r.start..r.end]) {
                *dst = *src as f64;
            }
        }
        x
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    ReferenceFirst,
    Speaker,
    /// An extra sweep of the reference speaker at `gain_db` (chain check).
    Probe,
    ReferenceLast,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepEvent {
    pub channel: usize,
    /// Start sample in the program.
    pub start: usize,
    pub kind: EventKind,
    /// Level of this sweep relative to the plan's level, dB (0 except for probes).
    pub gain_db: f64,
}

#[derive(Clone, Debug)]
pub struct MeasurementPlan {
    pub fs: u32,
    pub sweep: Sweep,
    /// Linear peak amplitude of the sweeps.
    pub amplitude: f64,
    /// Measured channels in order; `speakers[0]` is the timing reference.
    pub speakers: Vec<usize>,
    pub events: Vec<SweepEvent>,
    pub total_len: usize,
}

impl MeasurementPlan {
    pub fn new(fs: u32, speakers: &[usize], settings: &PlanSettings) -> Result<Self, PlanError> {
        Self::build(fs, speakers, settings, &[])
    }

    /// A chain check: the reference speaker at full level, then at each of `probes_db`
    /// (e.g. −10 dB), then at full level again. See the module docs.
    pub fn chain_check(fs: u32, reference: usize, settings: &PlanSettings, probes_db: &[f64]) -> Self {
        Self::build(fs, &[reference], settings, probes_db).expect("one speaker is always a valid plan")
    }

    fn build(fs: u32, speakers: &[usize], settings: &PlanSettings, probes_db: &[f64]) -> Result<Self, PlanError> {
        if speakers.is_empty() {
            return Err(PlanError::NoSpeakers);
        }
        for (i, ch) in speakers.iter().enumerate() {
            if speakers[..i].contains(ch) {
                return Err(PlanError::DuplicateChannel(*ch));
            }
        }
        let fsf = fs as f64;
        let sweep = Sweep::synchronized(&settings.sweep, fsf);
        let pre = (settings.pre_roll_s * fsf) as usize;
        let gap = (settings.gap_s * fsf) as usize;
        let tail = (settings.tail_s * fsf) as usize;
        let spacing = sweep.len() + gap;

        let mut events =
            vec![SweepEvent { channel: speakers[0], start: pre, kind: EventKind::ReferenceFirst, gain_db: 0.0 }];
        for &ch in &speakers[1..] {
            events.push(SweepEvent {
                channel: ch,
                start: pre + events.len() * spacing,
                kind: EventKind::Speaker,
                gain_db: 0.0,
            });
        }
        for &g in probes_db {
            events.push(SweepEvent {
                channel: speakers[0],
                start: pre + events.len() * spacing,
                kind: EventKind::Probe,
                gain_db: g.min(0.0),
            });
        }
        events.push(SweepEvent {
            channel: speakers[0],
            start: pre + events.len() * spacing,
            kind: EventKind::ReferenceLast,
            gain_db: 0.0,
        });
        let total_len = events.last().map_or(0, |e| e.start) + sweep.len() + tail;
        Ok(Self {
            fs,
            amplitude: db_to_lin(settings.level_dbfs.min(0.0)),
            sweep,
            speakers: speakers.to_vec(),
            events,
            total_len,
        })
    }

    pub fn reference_channel(&self) -> usize {
        self.speakers[0]
    }

    pub fn duration_s(&self) -> f64 {
        self.total_len as f64 / self.fs as f64
    }

    /// Render the playable program.
    pub fn program(&self) -> Program {
        let mut signal = vec![0.0f32; self.total_len];
        let mut routes = Vec::with_capacity(self.events.len());
        for e in &self.events {
            let end = e.start + self.sweep.len();
            let a = self.amplitude * db_to_lin(e.gain_db);
            for (dst, src) in signal[e.start..end].iter_mut().zip(&self.sweep.samples) {
                *dst = (src * a) as f32;
            }
            routes.push(Route { start: e.start, end, channel: e.channel });
        }
        Program { fs: self.fs, signal, routes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_layout() {
        let p = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();
        assert_eq!(p.events.len(), 3);
        assert_eq!(p.events[0].kind, EventKind::ReferenceFirst);
        assert_eq!(p.events[2].channel, 0);
        assert!(p.events[1].start > p.events[0].start + p.sweep.len());
        let prog = p.program();
        assert_eq!(prog.len(), p.total_len);
        let mut cur = 0;
        assert_eq!(prog.sample_at(0, &mut cur), None);
        let (ch, _) = prog.sample_at(p.events[1].start + 10, &mut cur).unwrap();
        assert_eq!(ch, 1);
        assert_eq!(prog.max_channel(), Some(1));
    }

    #[test]
    fn chain_check_layout() {
        let p = MeasurementPlan::chain_check(48_000, 1, &PlanSettings::default(), &[-10.0]);
        let kinds: Vec<EventKind> = p.events.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::ReferenceFirst, EventKind::Probe, EventKind::ReferenceLast]);
        assert!(p.events.iter().all(|e| e.channel == 1));
        let prog = p.program();
        let peak =
            |e: &SweepEvent| prog.signal[e.start..e.start + p.sweep.len()].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let ratio = peak(&p.events[1]) / peak(&p.events[0]);
        assert!((20.0 * (ratio as f64).log10() + 10.0).abs() < 0.05, "{ratio}");
    }

    #[test]
    fn plan_errors() {
        assert_eq!(MeasurementPlan::new(48_000, &[], &PlanSettings::default()).unwrap_err(), PlanError::NoSpeakers);
        assert_eq!(
            MeasurementPlan::new(48_000, &[1, 1], &PlanSettings::default()).unwrap_err(),
            PlanError::DuplicateChannel(1)
        );
    }
}
