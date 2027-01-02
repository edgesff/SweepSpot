//! Panel types in the Room planner: the chooser on a treatment piece's card and the editor that
//! lists the types and takes their absorption and scattering coefficients.

use super::{commit_edit, object_index, sync_model, Controller};
use crate::{AppWindow, Planner, PlannerPanelType, PlannerPanelTypePoint};
use slint::{ComponentHandle, SharedString};
use sph_core::acoustics::BANDS_HZ;
use sph_core::panel_type::{PanelType, PANEL_TYPE_HZ};
use sph_core::planner::Layout;
use sph_core::units;
use std::cell::RefCell;
use std::rc::Rc;

/// First entry of the chooser: the absorption of the piece's kind, no panel type.
pub(super) const BUILT_IN: &str = sph_core::panel_type::PANEL_TYPE_BUILT_IN;

/// Last entry of the chooser: adds the ready-made diffuser ([`Layout::add_basic_diffuser`]).
const ADD_BASIC: &str = sph_core::panel_type::PANEL_TYPE_ADD_BASIC;

/// What the chooser and the editor show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PanelTypesPatch {
    /// [`BUILT_IN`], then the name of each type, then [`ADD_BASIC`] unless the layout has it.
    pub(super) choices: Vec<SharedString>,
    pub(super) rows: Vec<PlannerPanelType>,
    /// Row and id of the type the editor shows (-1 and 0: there is none).
    pub(super) edit_index: i32,
    pub(super) edit_id: i32,
    pub(super) edit_name: String,
    pub(super) points: Vec<PlannerPanelTypePoint>,
    pub(super) summary: String,
    /// The scattering coefficient per octave band.
    pub(super) scattering: Vec<PlannerPanelTypePoint>,
}

/// The type the editor shows: `wanted` if the layout has it, else the first one.
pub(super) fn shown_panel_type(layout: &Layout, wanted: Option<u32>) -> Option<u32> {
    wanted.filter(|&id| layout.panel_type(id).is_some()).or(layout.panel_types.first().map(|t| t.id))
}

/// Position of the object's type in the chooser: 0 for the built-in values.
pub(super) fn chooser_index(layout: &Layout, k: usize) -> i32 {
    layout
        .objects
        .get(k)
        .and_then(|o| layout.panel_type_of(o))
        .and_then(|t| layout.panel_types.iter().position(|u| u.id == t.id))
        .map_or(0, |at| at as i32 + 1)
}

/// Label of a value field: "63 Hz", "1.25 kHz".
fn hz_label(hz: f64) -> String {
    if hz >= 1000.0 {
        format!("{} kHz", hz / 1000.0)
    } else {
        format!("{hz} Hz")
    }
}

/// A value as its field shows it: as typed, with at least two decimals ("1.00", "0.683").
fn point_text(a: f64) -> String {
    let short = format!("{a}");
    match short.split_once('.') {
        Some((_, decimals)) if decimals.len() >= 2 => short,
        _ => format!("{a:.2}"),
    }
}

/// The octave-band values the calculations take from `t`.
fn octave_summary(t: &PanelType) -> String {
    let Some(alpha) = t.octave_alpha() else { return String::new() };
    let bands: Vec<String> = BANDS_HZ.iter().zip(alpha).map(|(&hz, a)| format!("{} {a:.2}", hz_label(hz))).collect();
    format!("Octave bands as calculated: {}", bands.join(" · "))
}

pub(super) fn build_panel_types(layout: &Layout, edit: Option<u32>) -> PanelTypesPatch {
    let choices = std::iter::once(BUILT_IN.into())
        .chain(layout.panel_types.iter().map(|t| t.label().into()))
        .chain(layout.basic_diffuser().is_none().then(|| ADD_BASIC.into()))
        .collect();
    let rows = layout
        .panel_types
        .iter()
        .map(|t| PlannerPanelType {
            id: t.id as i32,
            name: t.label().into(),
            note: match layout.panel_type_users(t.id) {
                0 => "Not used".into(),
                1 => "Used by 1 piece".into(),
                n => format!("Used by {n} pieces").into(),
            },
        })
        .collect();
    let shown = shown_panel_type(layout, edit).and_then(|id| layout.panel_types.iter().position(|t| t.id == id));
    let Some(at) = shown else {
        return PanelTypesPatch { choices, rows, edit_index: -1, ..PanelTypesPatch::default() };
    };
    let t = &layout.panel_types[at];
    let points = PANEL_TYPE_HZ
        .iter()
        .zip(t.alpha)
        .enumerate()
        .map(|(i, (&hz, a))| PlannerPanelTypePoint {
            label: hz_label(hz).into(),
            value: a.map(point_text).unwrap_or_default().into(),
            required: PanelType::is_required(i),
        })
        .collect();
    let scattering = BANDS_HZ
        .iter()
        .zip(t.scattering)
        .map(|(&hz, s)| PlannerPanelTypePoint {
            label: hz_label(hz).into(),
            value: s.map(point_text).unwrap_or_default().into(),
            required: false,
        })
        .collect();
    PanelTypesPatch {
        choices,
        rows,
        edit_index: at as i32,
        edit_id: t.id as i32,
        edit_name: t.name.clone(),
        points,
        summary: octave_summary(t),
        scattering,
    }
}

pub(super) fn apply_panel_types(p: &Planner<'_>, patch: PanelTypesPatch) {
    sync_model(p.get_panel_type_choices(), |m| p.set_panel_type_choices(m), patch.choices);
    sync_model(p.get_panel_types(), |m| p.set_panel_types(m), patch.rows);
    p.set_panel_type_edit_index(patch.edit_index);
    p.set_panel_type_edit_id(patch.edit_id);
    p.set_panel_type_edit_name(patch.edit_name.into());
    sync_model(p.get_panel_type_points(), |m| p.set_panel_type_points(m), patch.points);
    p.set_panel_type_summary(patch.summary.into());
    sync_model(p.get_panel_type_scattering(), |m| p.set_panel_type_scattering(m), patch.scattering);
}

/// The panel type that entry `choice` of the chooser stands for: `Some(None)` for the built-in
/// values (entry 0), `Some(Some(id))` for a type of the layout, `None` for no entry. The last
/// entry ([`ADD_BASIC`]) adds its type.
pub(super) fn chooser_type_id(layout: &mut Layout, choice: i32) -> Option<Option<u32>> {
    match usize::try_from(choice).ok()? {
        0 => Some(None),
        n if n == layout.panel_types.len() + 1 && layout.basic_diffuser().is_none() => {
            Some(Some(layout.add_basic_diffuser()))
        }
        n => layout.panel_types.get(n - 1).map(|t| Some(t.id)),
    }
}

/// Give the treatment piece behind item `idx` the type at `choice` of the chooser (0: built-in).
pub(super) fn apply_panel_type_for_item(c: &mut Controller, idx: usize, choice: i32) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    if !c.layout.objects[k].kind.is_treatment() {
        return false;
    }
    let Some(id) = chooser_type_id(&mut c.layout, choice) else { return false };
    c.layout.set_object_panel_type(k, id)
}

/// Add a type and show it in the editor.
pub(super) fn add_panel_type(c: &mut Controller) -> bool {
    c.panel_type_edit = Some(c.layout.add_panel_type(""));
    true
}

/// Add a copy of the type `id` and show it in the editor.
pub(super) fn duplicate_panel_type(c: &mut Controller, id: u32) -> bool {
    let Some(copy) = c.layout.duplicate_panel_type(id) else { return false };
    c.panel_type_edit = Some(copy);
    true
}

/// Delete the type `id`; the editor then shows the type that was next to it.
pub(super) fn delete_panel_type(c: &mut Controller, id: u32) -> bool {
    let Some(at) = c.layout.panel_types.iter().position(|t| t.id == id) else { return false };
    if !c.layout.delete_panel_type(id) {
        return false;
    }
    let left = &c.layout.panel_types;
    c.panel_type_edit = left.get(at).or(left.last()).map(|t| t.id);
    true
}

/// A value typed in the field at position `i` of the type `id`: blank clears it. Refused for
/// text that is not a number from 0 to 1.5, and for clearing a required field.
pub(super) fn enter_panel_type_point(c: &mut Controller, id: u32, i: usize, text: &str) -> bool {
    match PanelType::parse_point(text) {
        Ok(value) => c.layout.set_panel_type_point(id, i, value),
        Err(_) => false,
    }
}

/// A scattering coefficient typed for octave band `band` of the type `id`: blank clears it.
/// Refused for text that is not a number from 0 to 1.5.
pub(super) fn enter_panel_type_scattering(c: &mut Controller, id: u32, band: usize, text: &str) -> bool {
    match PanelType::parse_point(text) {
        Ok(value) => c.layout.set_panel_type_scattering(id, band, value),
        Err(_) => false,
    }
}

/// The width in the Pattern width field (a small length, [`units::parse_small`]), if the
/// scattering can be estimated from it: 1 cm to 2 m.
pub(super) fn pattern_width(text: &str) -> Option<f64> {
    units::parse_small(text, f64::NAN).filter(|&w| PanelType::scattering_of_pattern(w).is_some())
}

/// All scattering values of the type `id` become the ones estimated from the pattern width in
/// `text` ([`pattern_width`]).
pub(super) fn estimate_panel_type_scattering(c: &mut Controller, id: u32, text: &str) -> bool {
    let Some(width) = pattern_width(text) else { return false };
    c.layout.estimate_panel_type_scattering(id, width)
}

pub(super) fn connect_panel_type_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_panel_type_chosen(move |index, choice| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_edit(&ctrl, None, move |c| apply_panel_type_for_item(c, idx, choice));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_panel_type_edit(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                // Open on the type of the piece the editor was opened from, if it has one.
                let of_item = usize::try_from(index)
                    .ok()
                    .and_then(|idx| object_index(&c.layout, idx))
                    .and_then(|k| c.layout.panel_type_of(&c.layout.objects[k]))
                    .map(|t| t.id);
                c.panel_type_edit = shown_panel_type(&c.layout, of_item.or(c.panel_type_edit));
                (c.ui.upgrade(), build_panel_types(&c.layout, c.panel_type_edit))
            };
            if let Some(ui) = ui {
                let p = ui.global::<Planner>();
                apply_panel_types(&p, patch);
                p.set_panel_editor_open(true);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_picked(move |id| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                c.panel_type_edit = shown_panel_type(&c.layout, u32::try_from(id).ok());
                (c.ui.upgrade(), build_panel_types(&c.layout, c.panel_type_edit))
            };
            if let Some(ui) = ui {
                apply_panel_types(&ui.global::<Planner>(), patch);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_add(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, add_panel_type);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_duplicate(move |id| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(id) = u32::try_from(id) else { return };
            commit_edit(&ctrl, None, move |c| duplicate_panel_type(c, id));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_delete(move |id| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(id) = u32::try_from(id) else { return };
            commit_edit(&ctrl, None, move |c| delete_panel_type(c, id));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_renamed(move |id, name| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(id) = u32::try_from(id) else { return };
            commit_edit(&ctrl, None, move |c| c.layout.rename_panel_type(id, &name));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_point_entered(move |id, i, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (Ok(id), Ok(i)) = (u32::try_from(id), usize::try_from(i)) else { return };
            commit_edit(&ctrl, None, move |c| enter_panel_type_point(c, id, i, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_scattering_entered(move |id, band, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (Ok(id), Ok(band)) = (u32::try_from(id), usize::try_from(band)) else { return };
            commit_edit(&ctrl, None, move |c| enter_panel_type_scattering(c, id, band, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_type_estimate_scattering(move |id, text| {
            let usable = pattern_width(&text).is_some();
            if let (Some(ctrl), Ok(id), true) = (weak.upgrade(), u32::try_from(id), usable) {
                commit_edit(&ctrl, None, move |c| estimate_panel_type_scattering(c, id, &text));
            }
            usable
        });
    }
}
