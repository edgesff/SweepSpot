//! Several room objects at once in the Room planner: the card for a selection of two or more
//! objects with the settings all of them have, its edits, the line that lists their own cards,
//! and moving a selection together with a dragged item.

use super::distance_locks::{apply_item_move_with_locks, DistanceLocks};
use super::item_ops::apply_panel_thickness;
use super::selection::SelectionState;
use super::selection_actions::refresh_selection_only;
use super::{
    commit_edit, heatmap_depends_on_item, item_locks, object_index, object_item, panel_types, parse_len, shown_height,
    Controller,
};
use crate::{AppWindow, Planner, PlannerGroup};
use slint::{ComponentHandle, SharedString};
use sph_core::mounting::{mounting, Mounting};
use sph_core::object_group::{
    height_limits, shared_offset_held, shown_air_gap, shown_height_mounted, size_limits, GroupName,
};
use sph_core::planner::{Layout, ObjectKind, RoomObject};
use sph_core::units;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What a field of the group card shows when the selected objects differ (the Panel type
/// chooser too: `Planner.mixed-text`).
pub(super) const MIXED: &str = "mixed";

/// Space between the panels of a grid until another is typed, m: 5 cm, or 2″ in imperial.
fn default_grid_spacing_m() -> f64 {
    if units::imperial() {
        2.0 * 0.0254
    } else {
        0.05
    }
}

/// The selected objects (indices into [`Layout::objects`]), in the order they were selected,
/// when the selection is two or more objects and nothing else.
pub(super) fn selected_objects(layout: &Layout, selection: &SelectionState) -> Option<Vec<usize>> {
    if selection.len() < 2 {
        return None;
    }
    selection.items().iter().map(|&i| object_index(layout, i)).collect()
}

/// Whether the Properties panel says why there is no group card: two or more items are selected
/// and one of them is the seat or a speaker.
pub(super) fn group_hint(layout: &Layout, selection: &SelectionState) -> bool {
    selection.len() >= 2 && selection.items().iter().any(|&i| object_index(layout, i).is_none())
}

/// The text all of `texts` share, or [`MIXED`].
fn common_text(mut texts: impl Iterator<Item = String>) -> String {
    let Some(first) = texts.next() else { return String::new() };
    if texts.all(|t| t == first) {
        first
    } else {
        MIXED.to_string()
    }
}

/// [`common_text`] for a field the card has, nothing for one it has not.
fn field_text(offered: bool, texts: impl Iterator<Item = String>) -> SharedString {
    if offered {
        common_text(texts).into()
    } else {
        SharedString::default()
    }
}

/// The numbers given out by [`group_tag`], by selection, and the next one to give out.
#[derive(Default)]
struct GroupTags {
    by_selection: HashMap<Vec<usize>, i32>,
    next: i32,
}

/// How many selections keep their number before all are forgotten.
const GROUP_TAGS_KEPT: usize = 1024;

thread_local! {
    static GROUP_TAGS: RefCell<GroupTags> = RefCell::new(GroupTags::default());
}

/// A number for the selection `indices` of the group card: a value typed in one of its fields
/// goes to the objects the card showed when it was typed ([`group_is`]). The same selection gets
/// the same number again and no two selections share one. After many selections the numbers
/// are forgotten and each selection gets a new one.
fn group_tag(indices: &[usize]) -> i32 {
    GROUP_TAGS.with(|tags| {
        let mut tags = tags.borrow_mut();
        if let Some(&tag) = tags.by_selection.get(indices) {
            return tag;
        }
        if tags.by_selection.len() >= GROUP_TAGS_KEPT {
            tags.by_selection.clear();
        }
        let tag = tags.next;
        tags.next = tag.checked_add(1).unwrap_or(0);
        tags.by_selection.insert(indices.to_vec(), tag);
        tag
    })
}

/// The tag of the group card the selection has now, if it has one.
pub(super) fn current_group_tag(c: &Controller) -> Option<i32> {
    selected_objects(&c.layout, &c.selection).map(|indices| group_tag(&indices))
}

/// Whether the group card still shows the selection it had the tag `tag` for.
pub(super) fn group_is(c: &Controller, tag: i32) -> bool {
    current_group_tag(c) == Some(tag)
}

/// The group card for the selection; `count` 0 when the selection is not two or more objects
/// and nothing else.
pub(super) fn build_group(layout: &Layout, selection: &SelectionState) -> PlannerGroup {
    let Some(indices) = selected_objects(layout, selection) else { return PlannerGroup::default() };
    let Some(group) = layout.object_group(&indices) else { return PlannerGroup::default() };
    let room = layout.room;
    let fields = group.fields;
    let objects = || indices.iter().map(|&k| &layout.objects[k]);
    let first = layout.objects[indices[0]];
    let first_type = panel_types::chooser_index(layout, indices[0]);
    let same_type = indices.iter().all(|&k| panel_types::chooser_index(layout, k) == first_type);
    let first_preset = first.panel_thickness_preset();
    let same_preset = objects().all(|o| o.panel_thickness_preset() == first_preset);
    // Where each piece is mounted, worked out once for the fields that show it: the air gap in
    // effect, and a wall panel's height as it hangs.
    let mounted = fields.air_gap || (fields.height && first.is_wall_panel());
    let mounts: Vec<Option<Mounting>> =
        objects().map(|o| (mounted && o.kind.is_treatment()).then(|| mounting(room, o))).collect();
    PlannerGroup {
        count: indices.len() as i32,
        first_item: object_item(layout, indices[0]) as i32,
        all_disabled: group.all_disabled,
        tag: group_tag(&indices),
        title: group.title().into(),
        noun: match group.name {
            GroupName::CeilingPanels | GroupName::WallPanels => "panels",
            GroupName::TreatmentPieces | GroupName::Kind(ObjectKind::Soffit) => "pieces",
            _ => "items",
        }
        .into(),
        has_thickness: fields.thickness,
        has_thickness_choice: fields.thickness_choice,
        has_air_gap: fields.air_gap,
        has_panel_type: fields.panel_type,
        has_size: fields.size,
        has_height: fields.height,
        has_grid: fields.grid,
        thickness_text: field_text(fields.thickness, objects().map(RoomObject::thickness_text)),
        air_gap_text: field_text(
            fields.air_gap,
            objects().zip(&mounts).map(|(o, m)| units::small(m.map_or_else(|| shown_air_gap(room, o), |m| m.gap))),
        ),
        width_text: field_text(fields.size, objects().map(|o| units::field(o.w))),
        depth_text: field_text(fields.size, objects().map(|o| units::field(o.d))),
        height_text: field_text(
            fields.height,
            objects().zip(&mounts).map(|(o, m)| units::field(shown_height_mounted(room, o, m.as_ref()))),
        ),
        depth_label: if fields.size_is_length { "LENGTH" } else { "DEPTH" }.into(),
        height_label: if first.kind == ObjectKind::Window {
            "TOP"
        } else if first.is_wall_panel() {
            "PANEL HEIGHT"
        } else {
            "HEIGHT"
        }
        .into(),
        thickness_choice_index: first_preset.filter(|_| fields.thickness_choice && same_preset).unwrap_or(-1),
        panel_type_index: if fields.panel_type && same_type { first_type } else { -1 },
        // Set when the cards are listed ([`super::selection::visible_cards`]).
        cards_shown: false,
        // As near to a square of panels as their count allows.
        grid_rows: (indices.len() as f64).sqrt().round().max(1.0) as i32,
        grid_spacing_text: units::small(default_grid_spacing_m()).into(),
        grid_along_length: first.d >= first.w,
    }
}

/// What the Properties panel shows for a selection of several items.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GroupCard {
    /// The card for a selection of two or more objects (`count` 0: no such selection).
    pub(super) group: PlannerGroup,
    /// Two or more items are selected and one of them is not an object: no group card, and a
    /// note that says why.
    pub(super) hint: bool,
}

pub(super) fn build_group_card(layout: &Layout, selection: &SelectionState) -> GroupCard {
    GroupCard { group: build_group(layout, selection), hint: group_hint(layout, selection) }
}

pub(super) fn apply_group_card(p: &Planner<'_>, card: GroupCard) {
    if !card.group.has_grid {
        p.set_grid_popup_open(false);
    }
    p.set_group_hint(card.hint);
    if p.get_group() != card.group {
        p.set_group(card.group);
    }
}

/// The thickness typed on the group card, given to every selected ceiling panel.
pub(super) fn apply_group_thickness(c: &mut Controller, text: &str) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    // Still what the field showed: no edit, even where the panels differ by less than it shows.
    let shown = common_text(indices.iter().map(|&k| c.layout.objects[k].thickness_text()));
    if text.trim() == shown {
        return false;
    }
    let Some(typed) = units::parse_small(text, f64::NAN) else { return false };
    c.layout.set_group_thickness(&indices, typed, units::imperial())
}

/// The air gap typed on the group card, given to every selected panel, each up to the largest
/// its wall or the ceiling above it leaves space for.
pub(super) fn apply_group_air_gap(c: &mut Controller, text: &str) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    let room = c.layout.room;
    let shown = common_text(indices.iter().map(|&k| units::small(shown_air_gap(room, &c.layout.objects[k]))));
    if text.trim() == shown {
        return false;
    }
    let Some(typed) = units::parse_small(text, f64::NAN) else { return false };
    c.layout.set_group_air_gap(&indices, typed)
}

/// Entry `choice` of the panel-type chooser (0: built-in), given to every selected treatment
/// piece.
pub(super) fn apply_group_panel_type(c: &mut Controller, choice: i32) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    if !c.layout.object_group(&indices).is_some_and(|g| g.fields.panel_type) {
        return false;
    }
    let Some(id) = panel_types::chooser_type_id(&mut c.layout, choice) else { return false };
    c.layout.set_group_panel_type(&indices, id)
}

/// The thickness chosen on the group card (0, 1, 2: 5, 10, 15 cm), given to every selected wall
/// panel as on its own card.
pub(super) fn apply_group_thickness_choice(c: &mut Controller, choice: i32) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    if !c.layout.object_group(&indices).is_some_and(|g| g.fields.thickness_choice) {
        return false;
    }
    let mut any = false;
    for k in indices {
        let idx = object_item(&c.layout, k);
        any |= apply_panel_thickness(c, idx, choice);
    }
    any
}

/// The width and the depth (a ceiling panel's length) typed on the group card, given to every
/// selected object. A text that is still what its field showed leaves that size as it is. Each
/// text is read as its field on a single card reads it, and nothing changes when one of them is
/// no length a single card would take.
pub(super) fn apply_group_size(c: &mut Controller, width: &str, depth: &str) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    if !c.layout.object_group(&indices).is_some_and(|g| g.fields.size) {
        return false;
    }
    let (min, max_w, max_d) = size_limits(c.layout.room, &c.layout.objects[indices[0]]);
    let typed = |text: &str, shown: String, max: f64| {
        if text.trim() == shown {
            Some(None)
        } else {
            parse_len(text, f64::NAN, min, max).map(Some)
        }
    };
    let shown_w = common_text(indices.iter().map(|&k| units::field(c.layout.objects[k].w)));
    let shown_d = common_text(indices.iter().map(|&k| units::field(c.layout.objects[k].d)));
    let (Some(w), Some(d)) = (typed(width, shown_w, max_w), typed(depth, shown_d, max_d)) else { return false };
    if w.is_none() && d.is_none() {
        return false;
    }
    c.layout.set_group_size(&indices, w, d)
}

/// The height typed on the group card, given to every selected object, each kept under its own
/// ceiling. The text is read against the widest limits among them, and nothing changes when it
/// is no height any of their single cards would take.
pub(super) fn apply_group_height(c: &mut Controller, text: &str) -> bool {
    let Some(indices) = selected_objects(&c.layout, &c.selection) else { return false };
    if !c.layout.object_group(&indices).is_some_and(|g| g.fields.height) {
        return false;
    }
    let room = c.layout.room;
    let shown = common_text(indices.iter().map(|&k| units::field(shown_height(room, &c.layout.objects[k]))));
    if text.trim() == shown {
        return false;
    }
    let limits = indices.iter().filter_map(|&k| height_limits(room, &c.layout.objects[k]));
    let (lo, hi) = limits.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (l, h)| (lo.min(l), hi.max(h)));
    let Some(h) = parse_len(text, f64::NAN, lo, hi) else { return false };
    c.layout.set_group_height(&indices, h)
}

/// List the selected objects' own cards under the group card, or fold them away again.
pub(super) fn toggle_group_cards(c: &mut Controller) {
    if let Some(tag) = current_group_tag(c) {
        c.selection.toggle_group_cards(tag);
    }
}

/// Whether dragging item `idx` moves the rest of the selection with it: it is one of several
/// selected items, whatever they are.
fn drags_selection(c: &Controller, idx: usize) -> bool {
    c.selection.len() > 1 && c.selection.contains(idx)
}

/// Where item `idx` of `layout` is on the plan, m: the seat, a speaker, or an object's centre.
pub(super) fn item_place(layout: &Layout, idx: usize) -> Option<(f64, f64)> {
    if idx == 0 {
        return Some((layout.seat.x, layout.seat.y));
    }
    match object_index(layout, idx) {
        Some(k) => Some(layout.objects[k].centre()),
        None => layout.speakers.get(idx - 1).map(|sp| (sp.pos.x, sp.pos.y)),
    }
}

/// Whether item `idx` of `layout` is a pinned seat, speaker or acoustic panel.
pub(super) fn is_pinned(layout: &Layout, idx: usize) -> bool {
    if idx == 0 {
        return layout.seat_pinned;
    }
    match object_index(layout, idx) {
        Some(k) => layout.objects[k].pinned && layout.objects[k].kind.is_wall_panel(),
        None => layout.speakers.get(idx - 1).is_some_and(|sp| sp.pinned),
    }
}

/// Whether item `idx`, one of the items `items` of `layout`, stays where it is when they move
/// together: a pinned seat, speaker or acoustic panel moves only when it is itself the dragged
/// item `dragged`, or the only item.
pub(super) fn stays_pinned(layout: &Layout, items: &[usize], dragged: Option<usize>, idx: usize) -> bool {
    items.len() > 1 && dragged != Some(idx) && is_pinned(layout, idx)
}

/// Item `idx` is asked for by itself (a double-click, "Edit properties…"): it joins the
/// selection as its main item, and under a group card the single cards are listed so that its
/// own card is there.
pub(super) fn focus_item(c: &mut Controller, idx: usize) {
    c.selection.focus_item(idx);
    if let Some(tag) = current_group_tag(c) {
        c.selection.show_group_cards(tag);
    }
}

/// The dragged item `idx` goes to `(x, y)`. An item that is one of several selected items, the
/// seat and speakers among them, takes the others along ([`move_selection`]).
pub(super) fn move_dragged(c: &mut Controller, idx: usize, x: f64, y: f64) {
    let mirror = c.mirror_lock;
    let locks = c.distance_locks();
    let group = drags_selection(c, idx);
    let Controller { layout, drag_start_layout, selection, axis_locks, .. } = c;
    match drag_start_layout.as_ref().filter(|_| group) {
        Some(start) if locks.lr || locks.head => {
            let same_items =
                start.speakers.len() == layout.speakers.len() && start.objects.len() == layout.objects.len();
            let Some(from) = item_place(start, idx).filter(|_| same_items) else {
                apply_item_move_with_locks(layout, idx, x, y, mirror, locks);
                return;
            };
            super::group_actions::shift_selection_with_locks(
                layout,
                start,
                selection.items(),
                Some(idx),
                x - from.0,
                y - from.1,
                mirror,
                locks,
                axis_locks,
            );
        }
        Some(start) => move_selection(layout, start, selection.items(), idx, x, y, mirror, axis_locks),
        None => apply_item_move_with_locks(layout, idx, x, y, mirror, locks),
    }
}

/// The part of the move `(dx, dy)`, m, that the objects among the items `items` of `layout` can
/// make together before one of them is at a wall ([`shared_offset_held`]). An object with a
/// locked axis does not move on it, so it does not stop the others on it. The dragged item
/// `dragged` bypasses `axis_locks` here: the UI constrains it via `CanvasState.apply-drag-constraints`,
/// while Rust applies `axis_locks` to the followers. A pinned panel does not move at all ([`stays_pinned`]).
pub(super) fn group_offset(
    layout: &Layout,
    items: &[usize],
    dragged: Option<usize>,
    dx: f64,
    dy: f64,
    axis_locks: &HashMap<usize, (bool, bool)>,
) -> (f64, f64) {
    let objects = items.iter().filter(|&&i| !stays_pinned(layout, items, dragged, i)).filter_map(|&i| {
        let held = if dragged == Some(i) { (false, false) } else { item_locks(axis_locks, i) };
        object_index(layout, i).map(|k| (&layout.objects[k], held))
    });
    shared_offset_held(layout.room, objects, dx, dy)
}

/// Whether the map shown has to follow the drag of item `idx` while it goes on: the item, or
/// with a selection that moves with it ([`move_dragged`]) the seat or a speaker in it that is
/// not pinned, is one the map depends on.
pub(super) fn drag_needs_heatmap(c: &Controller, idx: usize) -> bool {
    let Some(kind) = c.current_map_kind() else { return false };
    let placed = |i: usize| object_index(&c.layout, i).is_none() && heatmap_depends_on_item(kind, i, &c.layout);
    let items = c.selection.items();
    let carried = |i: usize| placed(i) && !stays_pinned(&c.layout, items, Some(idx), i);
    placed(idx) || (drags_selection(c, idx) && items.iter().any(|&i| carried(i)))
}

/// Move the items `items` of `layout` together: each goes as far from its place in `start` (the
/// layout when the drag began) as the dragged item `dragged` is from its own when it is at
/// `(x, y)`. The move stops where the first of the selected objects is at a wall
/// ([`group_offset`]), so they keep their places among themselves ([`shift_items`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn move_selection(
    layout: &mut Layout,
    start: &Layout,
    items: &[usize],
    dragged: usize,
    x: f64,
    y: f64,
    mirror: bool,
    axis_locks: &HashMap<usize, (bool, bool)>,
) {
    let same_items = start.speakers.len() == layout.speakers.len() && start.objects.len() == layout.objects.len();
    let Some(from) = item_place(start, dragged).filter(|_| same_items) else {
        apply_item_move_with_locks(layout, dragged, x, y, mirror, DistanceLocks::default());
        return;
    };
    let (dx, dy) = group_offset(start, items, Some(dragged), x - from.0, y - from.1, axis_locks);
    shift_items(layout, start, items, Some(dragged), dx, dy, mirror, axis_locks);
}

/// Put each of the items `items` of `layout` `(dx, dy)`, m, from its place in `start`, the one
/// rule for a drag and for the arrow keys. The seat and the speakers are kept inside the room by
/// their own rules, as when they move alone, and the seat goes first because those rules depend
/// on where it is. A follower with a locked axis stays on it (the UI constrains the dragged item
/// `dragged` on its locked axis via `CanvasState.apply-drag-constraints`, while Rust applies
/// `axis_locks` only to the other selected items), and a pinned seat, speaker or acoustic
/// panel that is not the dragged item stays where it is ([`stays_pinned`]). With Mirror L/R (`mirror`) a speaker whose
/// partner is selected too moves
/// by the offset like its partner and is not mirrored again; one whose partner is not selected
/// takes it along mirrored, as when it moves alone. With no dragged item, an item that has no
/// step to make is left as it is.
#[allow(clippy::too_many_arguments)]
pub(super) fn shift_items(
    layout: &mut Layout,
    start: &Layout,
    items: &[usize],
    dragged: Option<usize>,
    dx: f64,
    dy: f64,
    mirror: bool,
    axis_locks: &HashMap<usize, (bool, bool)>,
) {
    let seat_first = items.iter().filter(|&&i| i == 0).chain(items.iter().filter(|&&i| i != 0));
    for &idx in seat_first {
        let Some((px, py)) = item_place(start, idx) else { continue };
        if stays_pinned(start, items, dragged, idx) {
            continue;
        }
        let (lock_x, lock_y) = if dragged == Some(idx) { (false, false) } else { item_locks(axis_locks, idx) };
        let (step_x, step_y) = (if lock_x { 0.0 } else { dx }, if lock_y { 0.0 } else { dy });
        if dragged.is_none() && step_x == 0.0 && step_y == 0.0 {
            continue;
        }
        let is_speaker = idx > 0 && object_index(start, idx).is_none();
        let partner_selected =
            is_speaker && start.mirror_of(idx - 1).is_some_and(|partner| items.contains(&(partner + 1)));
        apply_item_move_with_locks(
            layout,
            idx,
            px + step_x,
            py + step_y,
            mirror && !partner_selected,
            DistanceLocks::default(),
        );
    }
}

pub(super) fn connect_group_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    p.set_mixed_text(MIXED.into());
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_thickness_entered(move |tag, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| group_is(c, tag) && apply_group_thickness(c, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_air_gap_entered(move |tag, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| group_is(c, tag) && apply_group_air_gap(c, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_size_entered(move |tag, width, depth| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| group_is(c, tag) && apply_group_size(c, &width, &depth));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_height_entered(move |tag, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| group_is(c, tag) && apply_group_height(c, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_thickness_chosen(move |choice| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| apply_group_thickness_choice(c, choice));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_panel_type_chosen(move |choice| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| apply_group_panel_type(c, choice));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_group_cards_toggled(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            refresh_selection_only(&ctrl, false, toggle_group_cards);
        });
    }
}
