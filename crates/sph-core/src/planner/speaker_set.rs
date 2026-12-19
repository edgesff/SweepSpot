//! Switching the speaker layout (Stereo, Stereo + sub, …) while keeping the room, the seat, the
//! furniture and the treatment, and remembering the speakers a switch takes away so switching
//! back puts them back exactly as they were.

use super::*;
use crate::channels::Role;
use crate::room::Point3;

/// How many speakers taken away by layout switches are remembered (the oldest are forgotten).
pub const SET_ASIDE_MAX: usize = 16;

/// A speaker a layout switch took away, kept so that switching back restores it unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetAsideSpeaker {
    /// Where it was in [`Layout::speakers`]; it goes back there when restored.
    pub index: usize,
    pub speaker: PlannedSpeaker,
}

impl LayoutPreset {
    /// The speakers this layout has, by role, in the order [`Layout::preset`] places them.
    pub const fn roles(self) -> &'static [Role] {
        match self {
            LayoutPreset::Stereo => &[Role::Left, Role::Right],
            LayoutPreset::StereoSub => &[Role::Left, Role::Right, Role::Sub],
            LayoutPreset::StereoTwoSubs => &[Role::Left, Role::Right, Role::Sub, Role::Sub],
            LayoutPreset::Surround51 => {
                &[Role::Left, Role::Right, Role::Center, Role::Sub, Role::SurroundLeft, Role::SurroundRight]
            }
        }
    }
}

impl Layout {
    /// This layout with the speakers of `preset`; everything else (room, seat, furniture,
    /// treatment, settings) stays as it is.
    ///
    /// - A speaker whose role the preset also has stays exactly where and as it is (the first
    ///   ones of each role, in list order).
    /// - A speaker the preset does not have is taken away and remembered in
    ///   [`Layout::set_aside`].
    /// - A speaker the preset needs comes back from [`Layout::set_aside`] if one of that role is
    ///   remembered (the one taken away last first), at its old place in the list and unchanged
    ///   unless the room has changed so that it no longer fits. Otherwise a new one is placed
    ///   where the preset would put it relative to the seat and the main pair, as close as the
    ///   room and the other speakers allow.
    ///
    /// So switching to another layout and back gives the same speakers as before, and choosing
    /// the layout already in use changes nothing.
    pub fn with_speaker_preset(&self, preset: LayoutPreset) -> Layout {
        let want = preset.roles();
        let mut filled = vec![false; want.len()];
        let mut kept = Vec::with_capacity(want.len());
        let mut removed = Vec::new();
        for (index, sp) in self.speakers.iter().enumerate() {
            match (0..want.len()).find(|&k| !filled[k] && want[k] == sp.role) {
                Some(k) => {
                    filled[k] = true;
                    kept.push(*sp);
                }
                None => removed.push(SetAsideSpeaker { index, speaker: *sp }),
            }
        }
        let missing: Vec<usize> = (0..want.len()).filter(|&k| !filled[k]).collect();
        if removed.is_empty() && missing.is_empty() {
            return self.clone();
        }

        // Bring back remembered speakers of the missing roles; the rest are new.
        let mut stash = self.set_aside.clone();
        let mut restored = Vec::new();
        let mut new_slots = Vec::new();
        for k in missing {
            match stash.iter().position(|s| s.speaker.role == want[k]) {
                Some(j) => restored.push(stash.remove(j)),
                None => new_slots.push(k),
            }
        }
        restored.sort_by_key(|s| s.index);

        let mut out = self.clone();
        let mut is_restored = vec![false; kept.len()];
        out.speakers = kept;
        for s in &restored {
            let at = s.index.min(out.speakers.len());
            out.speakers.insert(at, s.speaker);
            is_restored.insert(at, true);
        }
        removed.extend(stash);
        removed.truncate(SET_ASIDE_MAX);
        out.set_aside = removed;

        // A restored speaker stays as it was unless the room changed under it.
        let (room, seat, frame) = (out.room, out.seat, out.aim_frame());
        for (sp, _) in out.speakers.iter_mut().zip(&is_restored).filter(|(_, &r)| r) {
            sp.pos = clamp_speaker_pos(room, seat, frame, sp, 0.0);
        }

        if !new_slots.is_empty() {
            let spots = out.preset_spots(preset);
            for k in new_slots {
                let target = spots[k];
                let candidates = vec![target, out.spot_for_new(want[k])];
                let mut sp = PlannedSpeaker::new(want[k], out.pick_clear_spot(candidates, target.z));
                sp.pos = clamp_speaker_pos(out.room, out.seat, frame, &sp, 0.0);
                out.speakers.push(sp);
            }
        }
        out
    }

    /// Where `preset` would put each of its speakers (in [`LayoutPreset::roles`] order) in this
    /// layout: the preset's own arrangement for a room turned to face the way this one faces,
    /// moved so that its seat sits on this seat and its main pair at the depth of this pair.
    /// Speakers nearer the seat than the pair in the preset (surrounds, a back sub) keep their
    /// offset from the seat; the others keep theirs from the middle of the pair.
    fn preset_spots(&self, preset: LayoutPreset) -> Vec<Point3> {
        let u = self.mirror_axis();
        let lv = left_of(u);
        let model_room = Frame::of(u).map_or(self.room, |f| f.room_to(self.room));
        let model = Layout::preset(model_room, preset);
        let up = model.mirror_axis();
        let lvp = left_of(up);
        let dot = |a: Dir, x: f64, y: f64| a.0 * x + a.1 * y;
        let pair_depth = |lay: &Layout, dir: Dir| {
            find_lr(&lay.speakers).map(|(li, ri)| {
                let (l, r) = (lay.speakers[li].pos, lay.speakers[ri].pos);
                dot(dir, 0.5 * (l.x + r.x) - lay.seat.x, 0.5 * (l.y + r.y) - lay.seat.y)
            })
        };
        let depth_model = pair_depth(&model, up).unwrap_or(0.0);
        let depth = pair_depth(self, u).unwrap_or(depth_model);
        let pair_model = (model.seat.x + up.0 * depth_model, model.seat.y + up.1 * depth_model);
        let pair = (self.seat.x + u.0 * depth, self.seat.y + u.1 * depth);

        model
            .speakers
            .iter()
            .map(|sp| {
                let q = sp.pos;
                let to_seat = (q.x - model.seat.x).hypot(q.y - model.seat.y);
                let to_pair = (q.x - pair_model.0).hypot(q.y - pair_model.1);
                let (from, to) = if to_seat < to_pair {
                    ((model.seat.x, model.seat.y), (self.seat.x, self.seat.y))
                } else {
                    (pair_model, pair)
                };
                let (dx, dy) = (q.x - from.0, q.y - from.1);
                let (a, b) = (dot(up, dx, dy), dot(lvp, dx, dy));
                Point3::new(to.0 + a * u.0 + b * lv.0, to.1 + a * u.1 + b * lv.1, q.z)
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "speaker_set_tests.rs"]
mod tests;
