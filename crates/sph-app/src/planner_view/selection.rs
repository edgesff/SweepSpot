//! Multi-selection state and docked Properties-panel card projection for the Room planner.

use super::ceiling_tools::has_ceiling_panels;
use super::group_actions::{selection_flags, SelectionFlags};
use super::group_tools::{apply_group_card, build_group_card, GroupCard};
use super::{
    build_selection_card_with_locks, item_count, object_index, seat_color, speaker_color, sub_controls, Controller,
};
use crate::{Planner, PlannerGroup, PlannerSelectedCard};
use slint::{Color, Model, ModelRc, VecModel};
use sph_core::planner::{Analysis, Layout, ObjectKind, RoomObject};
use sph_core::units;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(super) enum CardsUpdate {
    InPlace { model: Rc<VecModel<PlannerSelectedCard>>, rows: Vec<PlannerSelectedCard> },
    Replace(Rc<VecModel<PlannerSelectedCard>>),
}

/// What goes with the cards: how many items are selected, whether the layout has a ceiling
/// panel, and the group card.
pub(super) struct CardsHead {
    sel_count: i32,
    has_ceiling_panels: bool,
    group: GroupCard,
    flags: SelectionFlags,
}

pub(super) fn prepare_cards_update(c: &mut Controller) -> (CardsHead, CardsUpdate) {
    let mut group = build_group_card(&c.layout, &c.selection);
    let rows = visible_cards(c, &mut group.group);
    let flags = selection_flags(&c.layout, &c.selection, &c.axis_locks);
    let sel_count = CardsHead {
        sel_count: c.selection.len() as i32,
        has_ceiling_panels: has_ceiling_panels(&c.layout),
        group,
        flags,
    };
    let same_keys = rows.len() == c.cards_model.row_count()
        && rows.iter().enumerate().all(|(i, r)| {
            c.cards_model.row_data(i).is_some_and(|old| old.item_index == r.item_index && old.kind == r.kind)
        });
    if same_keys {
        (sel_count, CardsUpdate::InPlace { model: c.cards_model.clone(), rows })
    } else {
        let model = Rc::new(VecModel::from(rows));
        c.cards_model = model.clone();
        (sel_count, CardsUpdate::Replace(model))
    }
}

/// The cards the Properties panel lists. While the group card `group` is shown and the panel
/// lists the selection only, the selected objects' own cards are left out until they are asked
/// for ([`SelectionState::toggle_group_cards`]); `group.cards_shown` is set to whether they
/// were. Another group starts with its cards left out.
pub(super) fn visible_cards(c: &mut Controller, group: &mut PlannerGroup) -> Vec<PlannerSelectedCard> {
    let tag = (group.count >= 2).then_some(group.tag);
    c.selection.keep_group_cards(tag);
    group.cards_shown = tag.is_some_and(|t| c.selection.group_cards_shown(t));
    if tag.is_some() && !group.cards_shown && !c.properties_show_all {
        return Vec::new();
    }
    build_selected_cards(&c.layout, &c.analysis, &c.selection, c.properties_show_all, c.mirror_lock, &c.axis_locks)
}

pub(super) fn apply_cards_update(p: &Planner, head: CardsHead, upd: CardsUpdate) {
    p.set_selected_count(head.sel_count);
    p.set_selected_rotatable(head.flags.can_rotate);
    p.set_selected_all_locked_x(head.flags.all_locked_x);
    p.set_selected_all_locked_y(head.flags.all_locked_y);
    p.set_selected_any_pinnable(head.flags.any_pinnable);
    p.set_selected_all_pinned(head.flags.all_pinned);
    p.set_selected_any_disableable(head.flags.any_disableable);
    p.set_selected_all_disabled(head.flags.all_disabled);
    p.set_selected_any_removable(head.flags.any_removable);
    p.set_has_ceiling_panels(head.has_ceiling_panels);
    apply_group_card(p, head.group);
    match upd {
        CardsUpdate::InPlace { model, rows } => {
            for (i, row) in rows.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
            }
        }
        CardsUpdate::Replace(model) => {
            p.set_selected_cards(ModelRc::from(model));
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct SelectionState {
    items: Vec<usize>,
    primary: Option<usize>,
    collapsed: HashSet<usize>,
    /// The tag of the group card whose objects' own cards are listed under it.
    group_cards: Option<i32>,
}

impl SelectionState {
    #[cfg(test)]
    pub fn single(idx: usize) -> Self {
        Self { items: vec![idx], primary: Some(idx), ..Self::default() }
    }

    pub fn primary(&self) -> Option<usize> {
        self.primary
    }

    pub fn items(&self) -> &[usize] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn contains(&self, idx: usize) -> bool {
        self.items.contains(&idx)
    }

    pub fn is_collapsed(&self, idx: usize) -> bool {
        self.collapsed.contains(&idx)
    }

    /// Whether the own cards of the objects of the group card with the tag `tag` are listed.
    pub fn group_cards_shown(&self, tag: i32) -> bool {
        self.group_cards == Some(tag)
    }

    /// List the own cards of the objects of the group card with the tag `tag`.
    pub fn show_group_cards(&mut self, tag: i32) {
        self.group_cards = Some(tag);
    }

    /// List the own cards of the objects of the group card with the tag `tag`, or fold them.
    pub fn toggle_group_cards(&mut self, tag: i32) {
        self.group_cards = if self.group_cards == Some(tag) { None } else { Some(tag) };
    }

    /// The group card now has the tag `tag` (`None`: there is none): the cards asked for under
    /// another group card are folded again.
    pub fn keep_group_cards(&mut self, tag: Option<i32>) {
        if self.group_cards != tag {
            self.group_cards = None;
        }
    }

    pub fn select_single(&mut self, idx: usize) {
        self.items.clear();
        self.items.push(idx);
        self.primary = Some(idx);
    }

    /// Plain press on canvas: preserve multi-selection when pressing an already-selected item.
    pub fn press_item(&mut self, idx: usize) {
        if self.items.contains(&idx) {
            self.primary = Some(idx);
        } else {
            self.select_single(idx);
        }
    }

    pub fn toggle_item(&mut self, idx: usize) {
        if let Some(pos) = self.items.iter().position(|&x| x == idx) {
            self.items.remove(pos);
            if self.primary == Some(idx) {
                self.primary = self.items.last().copied();
            }
        } else {
            self.items.push(idx);
            self.primary = Some(idx);
        }
    }

    pub fn focus_item(&mut self, idx: usize) {
        if !self.items.contains(&idx) {
            self.items.push(idx);
        }
        self.primary = Some(idx);
    }

    pub fn select_all(&mut self, count: usize) {
        self.items = (0..count).collect();
        if !self.primary.is_some_and(|p| p < count) {
            self.primary = self.items.first().copied();
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.primary = None;
    }

    pub fn toggle_collapsed(&mut self, idx: usize) {
        if !self.collapsed.remove(&idx) {
            self.collapsed.insert(idx);
        }
    }

    pub fn set_all_collapsed(&mut self, collapsed: bool, total_count: usize, show_all: bool) {
        if collapsed {
            if show_all {
                for idx in 0..total_count {
                    self.collapsed.insert(idx);
                }
            } else {
                for &idx in &self.items {
                    self.collapsed.insert(idx);
                }
            }
        } else if show_all {
            self.collapsed.clear();
        } else {
            for &idx in &self.items {
                self.collapsed.remove(&idx);
            }
        }
    }

    pub fn clamp_to_count(&mut self, count: usize) {
        self.items.retain(|&i| i < count);
        self.collapsed.retain(|&i| i < count);
        if self.primary.is_some_and(|p| p >= count || !self.items.contains(&p)) {
            self.primary = self.items.last().copied();
        }
    }

    /// Move every selected and collapsed item to its index in `map`; an item mapped to `None`
    /// (or past the end of `map`) is dropped.
    pub fn remap(&mut self, map: &[Option<usize>]) {
        let to = |i: usize| map.get(i).copied().flatten();
        self.items = self.items.iter().filter_map(|&i| to(i)).collect();
        self.collapsed = self.collapsed.iter().filter_map(|&i| to(i)).collect();
        self.primary = self.primary.and_then(to).or_else(|| self.items.last().copied());
    }

    pub fn on_item_inserted(&mut self, at: usize) {
        for i in &mut self.items {
            if *i >= at {
                *i += 1;
            }
        }
        if let Some(p) = &mut self.primary {
            if *p >= at {
                *p += 1;
            }
        }
        let old = std::mem::take(&mut self.collapsed);
        for i in old {
            self.collapsed.insert(if i >= at { i + 1 } else { i });
        }
    }

    pub fn on_item_removed(&mut self, removed: usize) {
        self.items.retain(|&i| i != removed);
        for i in &mut self.items {
            if *i > removed {
                *i -= 1;
            }
        }
        self.primary = match self.primary {
            Some(p) if p == removed => self.items.last().copied(),
            Some(p) if p > removed => Some(p - 1),
            other => other,
        };
        let old = std::mem::take(&mut self.collapsed);
        for i in old {
            if i < removed {
                self.collapsed.insert(i);
            } else if i > removed {
                self.collapsed.insert(i - 1);
            }
        }
    }
}

/// Where each item of `old` is in `new` after a layout switch that changed only the speakers
/// ([`Layout::with_speaker_preset`]): the seat stays item 0, a speaker that was kept goes to its
/// new place, a speaker that was taken away has none, and the objects keep their order after the
/// new speakers.
pub(super) fn item_map_after_speaker_switch(old: &Layout, new: &Layout) -> Vec<Option<usize>> {
    let mut map = Vec::with_capacity(item_count(old));
    map.push(Some(0));
    // Kept speakers are unchanged and keep their order, so match them in order.
    let mut next = 0;
    for sp in &old.speakers {
        match new.speakers[next..].iter().position(|n| n == sp) {
            Some(k) => {
                map.push(Some(1 + next + k));
                next += k + 1;
            }
            None => map.push(None),
        }
    }
    map.extend((0..old.objects.len()).map(|k| (k < new.objects.len()).then(|| 1 + new.speakers.len() + k)));
    map
}

fn item_kind_and_color(layout: &Layout, idx: usize) -> (i32, Color) {
    if idx == 0 {
        return (0, seat_color());
    }
    if let Some(k) = object_index(layout, idx) {
        let o = layout.objects[k];
        let kind = match o.kind {
            ObjectKind::Rug => 4,
            ObjectKind::Door => 5,
            ObjectKind::Soffit => 6,
            ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => 7,
            ObjectKind::Window => 8,
            ObjectKind::Tv => 9,
            ObjectKind::Opening => 10,
            ObjectKind::Wall => 11,
            _ => 3,
        };
        let color = if o.kind.is_treatment() {
            Color::from_rgb_u8(16, 185, 129)
        } else if o.kind == ObjectKind::Rug {
            Color::from_rgb_u8(217, 119, 6)
        } else {
            Color::from_rgb_u8(100, 116, 139)
        };
        return (kind, color);
    }
    let sp_idx = idx - 1;
    let kind = layout.speakers.get(sp_idx).map_or(1, |sp| if sp.role.is_sub() { 2 } else { 1 });
    (kind, speaker_color(&layout.speakers, sp_idx))
}

fn item_subtitle(layout: &Layout, idx: usize) -> String {
    let room = layout.room;
    if idx == 0 {
        let s = layout.seat;
        let (mx, my, _, ml) = super::main_frame(room);
        let pct = ((s.y - my) / ml.max(1e-6) * 100.0).round();
        return format!("{} front · {} left · {pct:.0}% depth", units::len(s.y - my), units::len(s.x - mx));
    }
    if let Some(k) = object_index(layout, idx) {
        let o = layout.objects[k];
        let dims = if o.kind == ObjectKind::Window {
            let (z0, z1) = sph_core::openings::window_z(room, &o);
            format!("{} wide · glass {} tall", units::len(o.w.max(o.d)), units::len(z1 - z0))
        } else if o.kind == ObjectKind::Opening {
            let top = sph_core::openings::opening_top(room, &o.clamped(room));
            format!("{} wide · {} tall", units::len(o.w.max(o.d)), units::len(top))
        } else if o.is_ceiling_panel() {
            format!("{} × {} · under the ceiling", units::len(o.w), units::len(o.d))
        } else if o.is_ceiling_soffit() {
            format!("{} × {} · ceiling–wall", units::len(o.w), units::len(o.d))
        } else if o.kind == ObjectKind::Tv {
            let (z0, z1) = o.tv_z(room);
            format!("{} wide · screen {} tall", units::len(o.w.max(o.d)), units::len(z1 - z0))
        } else if o.kind.has_height() {
            format!("{} × {} × {}", units::len(o.w), units::len(o.d), units::len(super::shown_height(room, &o)))
        } else {
            format!("{} × {}", units::len(o.w), units::len(o.d))
        };
        let (mx, my, ..) = super::main_frame(room);
        return format!("{dims} · {} left, {} front", units::len(o.x - mx), units::len(o.y - my));
    }
    let Some(sp) = layout.speakers.get(idx - 1) else { return String::new() };
    let dist_seat = sp.pos.dist(&layout.seat);
    let (mx, my, ..) = super::main_frame(room);
    format!(
        "{} front · {} left · {} to ears",
        units::len(sp.pos.y - my),
        units::len(sp.pos.x - mx),
        units::len(dist_seat)
    )
}

fn stable_title(layout: &Layout, idx: usize, fallback: &str) -> String {
    if let Some(k) = object_index(layout, idx) {
        layout.object_display_name(k)
    } else if idx == 0 {
        layout.seat_display_name()
    } else if let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < layout.speakers.len()) {
        layout.speaker_display_name(sp_idx)
    } else {
        fallback.to_string()
    }
}

/// A wall panel's Air gap field: its text (a small length, [`units::small`]), whether it can be edited (the panel is on a wall),
/// and the note next to it. On a wall the field shows the gap in effect, which a tight room can
/// make smaller than the one set; off a wall, the gap that is set and has no effect there. A
/// ceiling panel always has one to set (a low ceiling can make it smaller); its note says how
/// high its underside is above the floor.
fn air_gap_fields(o: &RoomObject, m: &sph_core::mounting::Mounting) -> (String, bool, String) {
    if m.ceiling {
        return (units::small(m.gap), true, format!("Underside at {}", units::len(m.panel.0[2])));
    }
    if m.backing.is_none() {
        let set = o.air_gap.filter(|g| g.is_finite()).map_or(0.0, |g| g.clamp(0.0, sph_core::planner::AIR_GAP_MAX_M));
        return (units::small(set), false, "Not on a wall".to_string());
    }
    let note = if m.gap > 0.0 {
        format!("Front face {} from the wall", units::small(m.gap + o.panel_thickness_m()))
    } else {
        "Flush on the wall".to_string()
    };
    (units::small(m.gap), true, note)
}

pub(super) fn build_selected_cards(
    layout: &Layout,
    analysis: &Analysis,
    selection: &SelectionState,
    show_all: bool,
    mirror_lock: bool,
    axis_locks: &HashMap<usize, (bool, bool)>,
) -> Vec<PlannerSelectedCard> {
    let count = item_count(layout);
    let indices: Vec<usize> = if show_all { (0..count).collect() } else { selection.items().to_vec() };
    let mut out = Vec::with_capacity(indices.len());
    for idx in indices {
        if idx >= count {
            continue;
        }
        let card = build_selection_card_with_locks(layout, analysis, Some(idx), mirror_lock, axis_locks);
        let (kind, color) = item_kind_and_color(layout, idx);
        let door = object_index(layout, idx).map(|k| layout.objects[k]).filter(|o| o.kind == ObjectKind::Door);
        let window = object_index(layout, idx).map(|k| layout.objects[k]).filter(|o| o.kind == ObjectKind::Window);
        let tv = object_index(layout, idx).map(|k| layout.objects[k]).filter(|o| o.kind == ObjectKind::Tv);
        let (is_sub, sub_delay_ms, sub_gain_db, sub_invert, sub_phase_deg, sub_hw) =
            sub_controls::sub_card_fields(layout, analysis, idx);
        // A 5/10/15 cm panel, on a wall or under the ceiling: it has a thickness to choose.
        let (is_wall_panel, panel_thickness_index) = object_index(layout, idx)
            .map(|k| {
                let o = layout.objects[k];
                if o.kind.is_wall_panel() {
                    (true, o.panel_thickness_preset().unwrap_or(-1))
                } else {
                    (false, -1)
                }
            })
            .unwrap_or((false, -1));
        // A treatment piece: where its type is in the chooser (0: the built-in values).
        let treatment = object_index(layout, idx).filter(|&k| layout.objects[k].kind.is_treatment());
        let obj = object_index(layout, idx).map(|k| layout.objects[k]);
        let mounted = obj
            .filter(|o| o.kind.is_wall_panel() || o.is_vertical_soffit())
            .map(|o| (o, sph_core::mounting::mounting(layout.room, &o)));
        let panel_z = mounted.filter(|(o, _)| o.has_bottom_height()).map(|(_, m)| m.panel_z());
        let air_gap = mounted.filter(|(o, _)| o.kind.is_wall_panel()).map(|(o, m)| air_gap_fields(&o, &m));
        let custom_name = if idx == 0 {
            layout.seat_custom_name().unwrap_or_default().to_string()
        } else if let Some(k) = object_index(layout, idx) {
            layout.object_custom_name(k).unwrap_or_default().to_string()
        } else {
            layout.speaker_custom_name(idx - 1).unwrap_or_default().to_string()
        };
        let is_soffit = obj.is_some_and(|o| o.kind == ObjectKind::Soffit);
        let is_ceiling_soffit = obj.is_some_and(|o| o.is_ceiling_soffit());
        let has_bottom_height = obj.is_some_and(|o| o.has_bottom_height());
        let is_opening = obj.is_some_and(|o| o.kind == ObjectKind::Opening);
        let ceiling_panel = object_index(layout, idx).map(|k| layout.objects[k]).filter(|o| o.is_ceiling_panel());
        let is_ceiling_panel = ceiling_panel.is_some();
        let full_detail = if card.reference.is_empty() {
            card.detail.clone()
        } else if card.detail.is_empty() {
            card.reference.clone()
        } else {
            format!("{}\n\n{}", card.detail, card.reference)
        };
        out.push(PlannerSelectedCard {
            item_index: idx as i32,
            kind,
            title: stable_title(layout, idx, &card.title).into(),
            subtitle: item_subtitle(layout, idx).into(),
            detail: full_detail.into(),
            reference: card.reference.into(),
            lab_id: super::bass_panel::item_lab_id(layout, idx),
            color,
            collapsed: selection.is_collapsed(idx),
            selected: selection.contains(idx),
            is_primary: selection.primary() == Some(idx),
            removable: card.removable,
            pinnable: card.pinnable,
            pinned: card.pinned,
            disableable: card.disableable,
            disabled: card.disabled,
            openable: door.is_some(),
            open: door.is_some_and(|o| o.open),
            double_door: door.is_some_and(|o| o.double_door),
            rotatable: card.rotatable,
            lock_x: card.lock_x,
            lock_y: card.lock_y,
            can_center_x: card.can_center_x,
            can_center_y: card.can_center_y,
            x_text: card.x.into(),
            y_text: card.y.into(),
            z_text: card.z.into(),
            depth_text: card.depth.into(),
            head_dist_text: card.head_dist.into(),
            label_0: card.labels[0].clone().into(),
            label_1: card.labels[1].clone().into(),
            label_2: card.labels[2].clone().into(),
            label_3: card.labels[3].clone().into(),
            tip_0: card.tips[0].clone().into(),
            tip_1: card.tips[1].clone().into(),
            tip_2: card.tips[2].clone().into(),
            tip_3: card.tips[3].clone().into(),
            kind_editable: card.kind_editable,
            kind_index: i32::from(card.tower),
            woofer_text: card.woofer.into(),
            is_speaker: card.is_speaker,
            stand_mode: card.mount.stand_mode,
            stand_height_m: card.mount.stand_height_m,
            stand_height_max_m: card.mount.stand_height_max_m.max(0.05),
            stand_height_text: card.mount.stand_height_text.into(),
            stand_summary: card.mount.stand_summary.into(),
            lift_m: card.mount.lift_m,
            lift_max_m: card.mount.lift_max_m.max(0.05),
            lift_text: card.mount.lift_text.into(),
            lift_label: card.mount.lift_label.into(),
            surface_label: card.mount.surface_label.into(),
            surface_height_m: card.mount.surface_height_m,
            surface_tip: card.mount.surface_tip.into(),
            toe_auto: card.toe_auto,
            toe_deg: card.toe_deg,
            toe_text: card.toe_text.into(),
            toe_label: card.toe_label.into(),
            tilt_auto: card.tilt_auto,
            tilt_deg: card.tilt_deg,
            tilt_min: if card.tilt_min < 0.0 {
                card.tilt_min
            } else {
                sph_core::planner::BOOKSHELF_TILT_MIN_DEG as f32
            },
            tilt_max: if card.tilt_max > 0.0 {
                card.tilt_max
            } else {
                sph_core::planner::BOOKSHELF_TILT_MAX_DEG as f32
            },
            tilt_text: card.tilt_text.into(),
            tilt_label: card.tilt_label.into(),
            height_text: card.height.into(),
            is_wall_panel,
            is_ceiling_panel,
            panel_thickness_index,
            thickness_text: ceiling_panel.map(|o| o.thickness_text()).unwrap_or_default().into(),
            panel_bottom_text: panel_z.map(|(lo, _)| units::field(lo)).unwrap_or_default().into(),
            panel_top_text: panel_z.map(|(_, hi)| format!("Top at {}", units::len(hi))).unwrap_or_default().into(),
            air_gap_text: air_gap.as_ref().map(|g| g.0.clone()).unwrap_or_default().into(),
            air_gap_enabled: air_gap.as_ref().is_some_and(|g| g.1),
            air_gap_note: air_gap.map(|g| g.2).unwrap_or_default().into(),
            is_treatment: treatment.is_some(),
            panel_type_index: treatment.map_or(0, |k| super::panel_types::chooser_index(layout, k)),
            is_sub,
            sub_facing_auto: card.sub_facing_auto,
            sub_facing_label: card.sub_facing_label.into(),
            sub_delay_ms,
            sub_gain_db,
            sub_invert,
            sub_phase_deg,
            sub_hw: sub_hw.into(),
            is_window: window.is_some(),
            is_tv: tv.is_some(),
            double_glazed: window.is_some_and(|o| o.window.double),
            drapes: window.map_or(0, |o| o.window.drapes as i32),
            drapes_closed: window.is_some_and(|o| o.window.drapes_closed),
            sill_text: window
                .map(|o| units::field(sph_core::openings::window_z(layout.room, &o).0))
                .or_else(|| tv.map(|o| units::field(o.tv_z(layout.room).0)))
                .unwrap_or_default()
                .into(),
            custom_name: custom_name.into(),
            is_soffit,
            is_ceiling_soffit,
            has_bottom_height,
            is_opening,
            speaker_height_text: card.specs.height_text.into(),
            speaker_width_text: card.specs.width_text.into(),
            speaker_depth_text: card.specs.depth_text.into(),
            axis_x_text: card.specs.axis_x_text.into(),
            axis_y_text: card.specs.axis_y_text.into(),
            woofer_offset_text: card.specs.woofer_offset_text.into(),
            speaker_bottom_text: card.specs.bottom_text.into(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::planner::{analyze, LayoutPreset};
    use sph_core::room::RoomDims;

    #[test]
    fn multi_selection_toggle_press_and_index_shifts() {
        let mut sel = SelectionState::default();
        sel.select_single(1);
        assert_eq!(sel.items(), &[1]);
        assert_eq!(sel.primary(), Some(1));

        sel.toggle_item(2);
        sel.toggle_item(4);
        assert_eq!(sel.items(), &[1, 2, 4]);
        assert_eq!(sel.primary(), Some(4));

        sel.press_item(2);
        assert_eq!(sel.items(), &[1, 2, 4]);
        assert_eq!(sel.primary(), Some(2));

        sel.toggle_collapsed(4);
        assert!(sel.is_collapsed(4));
        sel.on_item_inserted(2);
        assert_eq!(sel.items(), &[1, 3, 5]);
        assert_eq!(sel.primary(), Some(3));
        assert!(sel.is_collapsed(5));

        sel.on_item_removed(3);
        assert_eq!(sel.items(), &[1, 4]);
        assert_eq!(sel.primary(), Some(4));
        assert!(sel.is_collapsed(4));
    }

    #[test]
    fn disabling_object_keeps_card_expanded_and_title_stable() {
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        let desk = lay.new_object(ObjectKind::Desk);
        lay.objects.push(desk);
        let desk_idx = 1 + lay.speakers.len();

        let mut sel = SelectionState::default();
        sel.select_single(1);
        sel.toggle_item(desk_idx);
        let a = analyze(&lay);
        let cards_on = build_selected_cards(&lay, &a, &sel, false, true, &HashMap::new());
        assert_eq!(cards_on.len(), 2);
        assert!(!cards_on[1].collapsed);
        assert!(!cards_on[1].disabled);
        assert_eq!(cards_on[1].title.as_str(), "Desk");

        lay.objects[0].disabled = true;
        let a2 = analyze(&lay);
        let cards_off = build_selected_cards(&lay, &a2, &sel, false, true, &HashMap::new());
        assert_eq!(cards_off.len(), 2);
        assert!(!cards_off[1].collapsed);
        assert!(cards_off[1].disabled);
        assert_eq!(cards_off[1].title.as_str(), "Desk");

        sel.toggle_collapsed(desk_idx);
        let cards_manual = build_selected_cards(&lay, &a2, &sel, false, true, &HashMap::new());
        assert!(cards_manual[1].collapsed);
        assert!(!cards_manual[0].collapsed);

        // show_all = true returns all room items even when only 2 are selected.
        let cards_all = build_selected_cards(&lay, &a2, &sel, true, true, &HashMap::new());
        assert_eq!(cards_all.len(), item_count(&lay));
        assert!(cards_all.iter().any(|c| !c.selected));
    }
}
