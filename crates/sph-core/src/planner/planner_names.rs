//! Custom display names for speakers, room elements, and the listening seat.
//!
//! [`crate::planner::RoomObject`] and [`crate::planner::PlannedSpeaker`] stay `Copy` by carrying
//! only a compact `name_id: u32` (`0` = unnamed); the strings live in [`Layout::names`]. Allocating
//! a fresh ID whenever a slot is shared guards against accidental aliasing after direct struct copies
//! or duplicates, and deleting/reordering objects or speakers never shifts names onto neighbors.

use super::{Layout, ObjectKind, PlannedSpeaker, RoomObject};
use crate::channels::Role;

/// Maximum length (in Unicode scalar values) kept for a custom element name.
pub const MAX_CUSTOM_NAME_LEN: usize = 64;

/// Serde predicate for omitting default `0` name IDs.
pub(crate) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Normalize a user-entered custom name: strip control characters, collapse line breaks to spaces,
/// trim whitespace, and cap length. Returns `None` when empty (meaning "use the default name").
pub fn sanitize_custom_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let mut out = String::with_capacity(cleaned.len().min(MAX_CUSTOM_NAME_LEN * 4));
    let mut prev_space = false;
    for ch in cleaned.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.chars().count() >= MAX_CUSTOM_NAME_LEN {
            break;
        }
    }
    let trimmed = out.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Compact default short label for a speaker when unnamed ("Main L", "Main R", "Sub 1", "Sub 2", …).
pub fn default_speaker_label(speakers: &[PlannedSpeaker], index: usize) -> String {
    let Some(sp) = speakers.get(index) else { return String::new() };
    match sp.role {
        Role::Left => "Main L".to_string(),
        Role::Right => "Main R".to_string(),
        Role::Sub => {
            let ord = speakers[..index].iter().filter(|s| s.role.is_sub()).count() + 1;
            format!("Sub {ord}")
        }
        other => other.short().to_string(),
    }
}

/// Default long name for a speaker when unnamed ("Left speaker", "Subwoofer 1", …).
pub fn default_speaker_name(speakers: &[PlannedSpeaker], index: usize) -> String {
    let Some(sp) = speakers.get(index) else { return String::new() };
    if sp.role.is_sub() {
        let total = speakers.iter().filter(|s| s.role.is_sub()).count();
        if total > 1 {
            let ord = speakers[..index].iter().filter(|s| s.role.is_sub()).count() + 1;
            return format!("Subwoofer {ord}");
        }
        return "Subwoofer".to_string();
    }
    format!("{} speaker", sp.role.name())
}

/// Lower-case article-friendly reference text for tips ("the Left speaker" vs "Front Left").
pub fn speaker_phrase(layout: &Layout, index: usize) -> String {
    if let Some(custom) = layout.speaker_custom_name(index) {
        return custom.to_string();
    }
    let Some(sp) = layout.speakers.get(index) else { return "the speaker".to_string() };
    format!("the {} speaker", sp.role.name())
}

/// Compact label clipped to `max_chars` Unicode characters with `…` if longer.
pub fn truncate_label(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

impl Layout {
    /// Custom name assigned to speaker `index`, if any.
    pub fn speaker_custom_name(&self, index: usize) -> Option<&str> {
        let id = self.speakers.get(index)?.name_id;
        if id == 0 {
            return None;
        }
        self.names.get(&id).map(String::as_str).filter(|s| !s.is_empty())
    }

    /// Custom name assigned to room object `index`, if any.
    pub fn object_custom_name(&self, index: usize) -> Option<&str> {
        let id = self.objects.get(index)?.name_id;
        if id == 0 {
            return None;
        }
        self.names.get(&id).map(String::as_str).filter(|s| !s.is_empty())
    }

    /// Custom name assigned to the listening seat, if any.
    pub fn seat_custom_name(&self) -> Option<&str> {
        let s = self.seat_name.trim();
        (!s.is_empty()).then_some(s)
    }

    /// Effective display name for the listening seat.
    pub fn seat_display_name(&self) -> String {
        if let Some(custom) = self.seat_custom_name() {
            return custom.to_string();
        }
        if self.seat_style.is_head() {
            "Head position".to_string()
        } else {
            "Listening seat".to_string()
        }
    }

    /// Effective long name for speaker `index` (custom name if set, else role default).
    pub fn speaker_display_name(&self, index: usize) -> String {
        if let Some(custom) = self.speaker_custom_name(index) {
            return custom.to_string();
        }
        default_speaker_name(&self.speakers, index)
    }

    /// Effective short plan label for speaker `index` (custom name truncated if set, else default).
    pub fn speaker_short_label(&self, index: usize) -> String {
        if let Some(custom) = self.speaker_custom_name(index) {
            return truncate_label(custom, 14);
        }
        default_speaker_label(&self.speakers, index)
    }

    /// Effective display name for object `index` in the current length units.
    pub fn object_display_name(&self, index: usize) -> String {
        self.object_display_name_in(index, crate::units::imperial())
    }

    /// Effective display name for object `index` in metric (`false`) or imperial (`true`) units.
    pub fn object_display_name_in(&self, index: usize, imperial: bool) -> String {
        if let Some(custom) = self.object_custom_name(index) {
            return custom.to_string();
        }
        self.objects.get(index).map_or_else(String::new, |o| o.display_name_in(imperial))
    }

    /// Effective short floor-plan label for object `index` in metric/imperial units.
    pub fn object_short_label_in(&self, index: usize, imperial: bool) -> String {
        if let Some(custom) = self.object_custom_name(index) {
            return truncate_label(custom, 14);
        }
        self.objects.get(index).map_or_else(String::new, |o| o.short_label_in(imperial))
    }

    /// Return a `RoomObject` copy suitable for duplicating (clears `name_id` so renaming the copy
    /// never mutates the original).
    pub fn unnamed_copy(o: RoomObject) -> RoomObject {
        RoomObject { name_id: 0, ..o }
    }

    fn name_id_shared(&self, id: u32, skip_speaker: Option<usize>, skip_object: Option<usize>) -> bool {
        if id == 0 {
            return false;
        }
        let in_speakers = self.speakers.iter().enumerate().any(|(i, s)| Some(i) != skip_speaker && s.name_id == id);
        let in_objects = self.objects.iter().enumerate().any(|(k, o)| Some(k) != skip_object && o.name_id == id);
        let in_stash = self.set_aside.iter().any(|s| s.speaker.name_id == id);
        in_speakers || in_objects || in_stash
    }

    fn alloc_name_id(&self) -> u32 {
        let max_used = self
            .names
            .keys()
            .copied()
            .chain(self.speakers.iter().map(|s| s.name_id))
            .chain(self.objects.iter().map(|o| o.name_id))
            .chain(self.set_aside.iter().map(|s| s.speaker.name_id))
            .max()
            .unwrap_or(0);
        if max_used < u32::MAX {
            return max_used + 1;
        }
        (1..u32::MAX).find(|id| !self.names.contains_key(id) && !self.name_id_shared(*id, None, None)).unwrap_or(1)
    }

    /// Set or clear the custom name of the listening seat. Returns `true` when it changed.
    pub fn set_seat_name(&mut self, raw: &str) -> bool {
        let next = sanitize_custom_name(raw).unwrap_or_default();
        if self.seat_name == next {
            return false;
        }
        self.seat_name = next;
        true
    }

    /// Set or clear the custom name of speaker `index`. Returns `true` when it changed.
    pub fn set_speaker_name(&mut self, index: usize, raw: &str) -> bool {
        if index >= self.speakers.len() {
            return false;
        }
        let next = sanitize_custom_name(raw);
        let cur_id = self.speakers[index].name_id;
        let cur = (cur_id != 0).then(|| self.names.get(&cur_id).map(String::as_str)).flatten();
        if cur == next.as_deref() {
            return false;
        }
        match next {
            None => {
                self.speakers[index].name_id = 0;
                if cur_id != 0 && !self.name_id_shared(cur_id, Some(index), None) {
                    self.names.remove(&cur_id);
                }
            }
            Some(name) => {
                let id = if cur_id != 0 && !self.name_id_shared(cur_id, Some(index), None) {
                    cur_id
                } else {
                    self.alloc_name_id()
                };
                self.speakers[index].name_id = id;
                self.names.insert(id, name);
            }
        }
        self.prune_unused_names();
        true
    }

    /// Set or clear the custom name of room object `index`. Returns `true` when it changed.
    pub fn set_object_name(&mut self, index: usize, raw: &str) -> bool {
        if index >= self.objects.len() {
            return false;
        }
        let next = sanitize_custom_name(raw);
        let cur_id = self.objects[index].name_id;
        let cur = (cur_id != 0).then(|| self.names.get(&cur_id).map(String::as_str)).flatten();
        if cur == next.as_deref() {
            return false;
        }
        match next {
            None => {
                self.objects[index].name_id = 0;
                if cur_id != 0 && !self.name_id_shared(cur_id, None, Some(index)) {
                    self.names.remove(&cur_id);
                }
            }
            Some(name) => {
                let id = if cur_id != 0 && !self.name_id_shared(cur_id, None, Some(index)) {
                    cur_id
                } else {
                    self.alloc_name_id()
                };
                self.objects[index].name_id = id;
                self.names.insert(id, name);
            }
        }
        self.prune_unused_names();
        true
    }

    /// Remove any entries from [`Layout::names`] no longer referenced by any speaker, object, or
    /// set-aside speaker, and normalize blank strings.
    pub fn prune_unused_names(&mut self) {
        self.seat_name = sanitize_custom_name(&self.seat_name).unwrap_or_default();
        if self.names.is_empty() {
            return;
        }
        let mut live = std::collections::BTreeSet::new();
        for s in &self.speakers {
            if s.name_id != 0 {
                live.insert(s.name_id);
            }
        }
        for o in &self.objects {
            if o.name_id != 0 {
                live.insert(o.name_id);
            }
        }
        for s in &self.set_aside {
            if s.speaker.name_id != 0 {
                live.insert(s.speaker.name_id);
            }
        }
        self.names.retain(|id, val| live.contains(id) && !val.trim().is_empty());
        for s in &mut self.speakers {
            if s.name_id != 0 && !self.names.contains_key(&s.name_id) {
                s.name_id = 0;
            }
        }
        for o in &mut self.objects {
            if o.name_id != 0 && !self.names.contains_key(&o.name_id) {
                o.name_id = 0;
            }
        }
    }

    /// Human-readable description of an object kind for fallback messages when no object exists.
    pub fn fallback_kind_name(kind: ObjectKind) -> &'static str {
        kind.name()
    }
}
