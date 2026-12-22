//! How far apart Auto-place sets the Left and Right speakers: as wide as the room lets them stand,
//! clear of the side walls, and the seat about as far from them as they are from each other.
//!
//! Without these rules the search ends close to the speakers: there the reflections off the walls
//! come too late to count as early ones, which is worth more points than anything else.

use super::*;

/// The rules for Left, Right and the seat that Auto-place keeps to (lengths in metres).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpacingRules {
    /// Each speaker stays this share of the room's width off its side wall,
    pub side_share: f64,
    /// but no more than this.
    pub side_most: f64,
    /// The speakers are at least this many times as far apart as they are from the seat,
    pub least_ratio: f64,
    /// and at most this many times (1: a triangle with equal sides).
    pub most_ratio: f64,
    /// The speakers are never further apart than this.
    pub most_apart: f64,
    /// They stand at least this share as far apart as the rules above allow.
    pub fill: f64,
    /// What makes the room usable; `None` to leave that out.
    pub room: Option<RoomRules>,
}

impl Default for SpacingRules {
    /// 20 % of the width is the least in a speaker maker's advice for the side walls, 4 m the most
    /// in the EBU's for the distance between the speakers.
    fn default() -> Self {
        Self {
            side_share: 0.20,
            side_most: 0.6096,
            least_ratio: 0.83,
            most_ratio: 1.0,
            most_apart: 4.0,
            fill: 0.90,
            room: Some(RoomRules::default()),
        }
    }
}

/// How Left and Right stand, m.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    pub apart: f64,
    /// Their mean distance to the seat, across the floor.
    pub to_seat: f64,
    /// Each one's distance to the wall beside it.
    pub sides: (f64, f64),
}

/// How the active Left and Right of `layout` stand; `None` without both of them.
pub fn spacing(layout: &Layout) -> Option<Spacing> {
    measure(layout, safe_room(layout.room), optimize::active_lr(layout)?)
}

pub(super) fn measure(layout: &Layout, room: RoomDims, (li, ri): (usize, usize)) -> Option<Spacing> {
    let (l, r, seat) = (layout.speakers[li].pos, layout.speakers[ri].pos, layout.seat);
    let across = |a: Point3, b: Point3| (a.x - b.x).hypot(a.y - b.y);
    let axis = snap8(frame::facing_lr(seat, l, r));
    let (a, b) = if usable::is_corner(axis) {
        let ((_, a), (_, b)) = reflections::side_gaps(room, seat, l, r);
        (a, b)
    } else {
        // A bay beside them is a hole in the wall, not more width.
        let lv = frame::left_of(axis);
        let side = |p: Point3| (p.x - seat.x) * lv.0 + (p.y - seat.y) * lv.1;
        let (on_left, on_right) = if side(l) >= side(r) { (l, r) } else { (r, l) };
        let walls = room.wall_segments();
        let to = |p: Point3, way: frame::Dir| usable::to_wall(room, &walls, p, way);
        (to(on_left, lv), to(on_right, (-lv.0, -lv.1)))
    };
    let found = Spacing { apart: across(l, r), to_seat: 0.5 * (across(l, seat) + across(r, seat)), sides: (a, b) };
    (found.to_seat > 1e-9 && a.is_finite() && b.is_finite()).then_some(found)
}

/// [`SpacingRules`] for one search: which of the distances it may change.
#[derive(Clone, Debug)]
pub(super) struct SpacingLimits {
    pub(super) rules: SpacingRules,
    pub(super) lr: (usize, usize),
    /// Whether the search may set how far apart Left and Right are (they move, unlocked).
    pub(super) apart: bool,
    /// Whether it may set how far they are from the seat, for how far apart they are.
    pub(super) ratio: bool,
    /// Whether the pair is aimed into a corner.
    pub(super) corner: bool,
    /// How they stand before the search: what is locked or pinned stays so.
    pub(super) start: Spacing,
    /// Whether the distance to the seat is locked: it limits how far apart they can stand.
    pub(super) head: bool,
    pub(super) usable: Option<Usable>,
}

impl SpacingLimits {
    /// How far off its side wall a speaker must be in `room` for a pair that stands as `s`, and the
    /// furthest that leaves for the two to stand apart. The width is that of the room where they
    /// stand; in a corner, where that depends on how far in they are, the room's shorter side.
    fn room_for(&self, s: &Spacing, room: RoomDims) -> (f64, f64) {
        let width = if self.corner {
            let [x0, y0, x1, y1] = room.main_box();
            (x1 - x0).min(y1 - y0)
        } else {
            s.apart + s.sides.0 + s.sides.1
        };
        let side = (self.rules.side_share * width).min(self.rules.side_most);
        let widest = (width - 2.0 * side).min(self.rules.most_apart);
        (side, if self.head { widest.min(self.rules.most_ratio * self.start.to_seat) } else { widest })
    }

    /// Whether `cand` keeps to the rules, for the distances the search may change.
    pub(super) fn allow(&self, cand: &Layout, room: RoomDims) -> bool {
        const TOL: f64 = 1e-6;
        let Some(s) = measure(cand, room, self.lr) else { return false };
        let ratio = s.apart / s.to_seat;
        if self.ratio && (ratio < self.rules.least_ratio - TOL || ratio > self.rules.most_ratio + TOL) {
            return false;
        }
        let usable = || self.usable.as_ref().is_none_or(|u| u.allow(cand, room, s.sides));
        if !self.apart {
            return usable();
        }
        let (side, widest) = self.room_for(&s, room);
        let [x0, y0, x1, y1] = room.main_box();
        let in_a_bay = |i: usize| {
            let p = cand.speakers[i].pos;
            p.x < x0 || p.x > x1 || p.y < y0 || p.y > y1
        };
        s.sides.0.min(s.sides.1) >= side - TOL
            && s.apart <= self.rules.most_apart + TOL
            && s.apart >= self.rules.fill * widest - TOL
            && !in_a_bay(self.lr.0)
            && !in_a_bay(self.lr.1)
            && usable()
    }

    /// Half spacings worth trying for a pair mirrored about the seat in `cand`: the widest that
    /// is allowed there, down to the least; or the one they keep.
    pub(super) fn halves(&self, cand: &Layout, room: RoomDims) -> Vec<f64> {
        if !self.apart {
            return vec![0.5 * self.start.apart];
        }
        let Some(s) = measure(cand, room, self.lr) else { return Vec::new() };
        let (side, widest) = self.room_for(&s, room);
        // The nearer wall holds both back, as they stay as far from the seat's middle line.
        let half = (0.5 * s.apart + s.sides.0.min(s.sides.1) - side).min(0.5 * widest);
        let least = 0.5 * self.rules.fill * widest;
        [1.0, 0.75, 0.5, 0.25, 0.0].iter().map(|t| least + t * (half - least)).filter(|h| *h > 0.0).collect()
    }

    /// Whether hardly more than one ratio is allowed, so that only the exact places will do.
    pub(super) fn one_ratio(&self) -> bool {
        self.rules.most_ratio - self.rules.least_ratio < 0.05
    }

    /// The same with another least share of the widest spacing.
    fn with_fill(&self, fill: f64) -> Self {
        Self { rules: SpacingRules { fill, ..self.rules }, ..self.clone() }
    }

    fn ratios(&self) -> [f64; 3] {
        let (a, b) = (self.rules.least_ratio, self.rules.most_ratio);
        [b, 0.5 * (a + b), a].map(|r| r.clamp(0.1, 1.9))
    }

    /// How far ahead of the seat a pair with half spacing `half` may stand.
    pub(super) fn depths(&self, half: f64) -> [f64; 3] {
        self.ratios().map(|r| half * ((2.0 / r).powi(2) - 1.0).sqrt())
    }

    /// Half spacings for a pair that stands `depth` ahead of the seat.
    pub(super) fn halves_at(&self, depth: f64) -> [f64; 3] {
        self.ratios().map(|r| depth / ((2.0 / r).powi(2) - 1.0).sqrt())
    }
}

/// What became of the rules in a search ([`auto_place_keeping`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpacingFound {
    /// The layout kept to them already, or there was nothing for them to say.
    #[default]
    Kept,
    /// It did not, and now does.
    Set,
    /// The widest spacing did not fit: they stand less far apart, but the other rules hold.
    Narrower,
    /// There is no place that keeps to them: the seat, Left and Right stay where they are.
    NoRoom,
}

/// `layout` with the speakers other than Left and Right that stand on or too close to furniture
/// moved to the nearest place clear of it, if they may move: the search tries places for Left,
/// Right and the seat with the others where they are, and takes none while one of them is there.
fn others_clear(layout: &Layout, room: RoomDims, what: OptimizeWhat) -> Layout {
    let mut out = layout.clone();
    let lr = optimize::active_lr(layout);
    let held = |i: usize| {
        let stays = |k: usize| layout.speakers[k].pinned || layout.speakers[k].disabled;
        stays(i) || layout.mirror_of(i).is_some_and(stays)
    };
    let frame = layout.aim_frame();
    let fits = |sp: &PlannedSpeaker| {
        let p = sp.pos;
        room.signed_wall_distance_xy(p.x, p.y) >= 0.1
            && cabinet_fits_oriented(room, layout.seat, frame, sp)
            && speaker_clear_of_objects(room, &layout.objects, layout.seat, frame, sp)
    };
    for (i, sp) in layout.speakers.iter().enumerate() {
        let may_move = if sp.role.is_sub() { what.subs } else { what.mains };
        let is_lr = lr.is_some_and(|(l, r)| i == l || i == r);
        if !may_move || is_lr || held(i) || speaker_clear_of_objects(room, &layout.objects, layout.seat, frame, sp) {
            continue;
        }
        let around = |ring: usize| {
            let n = 8 * ring;
            (0..n).map(move |k| (0.1 * ring as f64, std::f64::consts::TAU * k as f64 / n as f64))
        };
        let spot = (1..=30).flat_map(around).find_map(|(r, a)| {
            let pos = Point3 { x: sp.pos.x + r * a.cos(), y: sp.pos.y + r * a.sin(), ..sp.pos };
            let there = PlannedSpeaker { pos, ..*sp };
            fits(&there).then_some(pos)
        });
        if let Some(pos) = spot {
            out.speakers[i].pos = pos;
        }
    }
    out
}

/// [`optimize_keeping`] that keeps to `rules` too. Where nothing in the room does, the speakers
/// may stand less far apart, a step at a time, before anything else gives. What is pinned or
/// locked goes before a usable room.
pub(super) fn optimize_spaced(
    layout: &Layout,
    what: OptimizeWhat,
    keep: KeepDistances,
    rules: Option<SpacingRules>,
    cancel: &AtomicBool,
) -> Option<(Layout, SpacingFound)> {
    /// The least share of the widest spacing that is still worth it.
    const LEAST: f64 = 0.4;
    let Some(rules) = rules.filter(|r| optimize::limits_of(layout, what, keep, *r, None).is_some()) else {
        return optimize_search::optimize_ruled(layout, layout, what, keep, rules, cancel)
            .map(|l| (l, SpacingFound::Kept));
    };
    let room = safe_room(layout.room);
    let moves = optimize::moves(layout, what);
    let held = keep.lr || keep.head;
    let lengths = KeptLengths::of(layout, keep, None);
    let head = lengths.head();
    let starts = match &rules.room {
        Some(r) => usable::squared(layout, moves, r),
        None => vec![layout.clone()],
    };
    let starts: Vec<Layout> = starts.iter().map(|l| others_clear(l, room, what)).collect();
    let mut tries: Vec<(&Layout, SpacingRules)> = starts.iter().map(|l| (l, rules)).collect();
    if rules.room.is_some() && (held || moves != (true, true)) {
        tries.extend(starts.iter().map(|l| (l, SpacingRules { room: None, ..rules })));
    }
    for (start, rules) in tries {
        let Some(limits) = optimize::limits_of(start, what, keep, rules, head) else { continue };
        let clear = |l: &Layout| limits.usable.as_ref().is_none_or(|u| u.clear_of_subs(l));
        let kept = |fill: f64| start == layout && limits.with_fill(fill).allow(layout, room) && clear(layout);
        let with = |from: &Layout, fill: f64| -> Option<Option<Layout>> {
            let rules = SpacingRules { fill, ..rules };
            let found = optimize_search::optimize_ruled(from, layout, what, keep, Some(rules), cancel)?;
            let fits = limits.with_fill(fill).allow(&found, room)
                && lengths.hold_in(&found)
                && movable_clear_of_objects(&found, room, what);
            Some(fits.then_some(found))
        };
        if let Some(found) = with(start, rules.fill)? {
            return Some((found, if kept(rules.fill) { SpacingFound::Kept } else { SpacingFound::Set }));
        }
        if !limits.apart || rules.fill <= LEAST {
            continue;
        }
        let Some(mut found) = with(start, LEAST)? else { continue };
        // From the layout that fits, as far out as it goes.
        let mut fill = LEAST;
        loop {
            let mut steps = (9..=20).rev().map(|k| 0.05 * k as f64);
            let steps = steps.by_ref().skip_while(|f| *f > rules.fill + 1e-9).take_while(|f| *f > fill + 1e-9);
            let mut wider = None;
            for step in steps {
                if let Some(next) = with(&found, step)? {
                    wider = Some((next, step));
                    break;
                }
            }
            let Some(next) = wider else { break };
            (found, fill) = next;
        }
        let how = if kept(fill) {
            SpacingFound::Kept
        } else if fill >= rules.fill - 1e-9 {
            SpacingFound::Set
        } else {
            SpacingFound::Narrower
        };
        return Some((found, how));
    }
    let rest = OptimizeWhat { seat: false, mains: false, ..what };
    optimize_search::optimize_ruled(layout, layout, rest, keep, Some(rules), cancel).map(|l| (l, SpacingFound::NoRoom))
}

#[cfg(test)]
#[path = "spacing_tests.rs"]
mod tests;
