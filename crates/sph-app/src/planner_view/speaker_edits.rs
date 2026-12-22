//! Callbacks and pure edit helpers for custom element names (#35), ceiling–wall soffit trap
//! creation and mount switching (#32), and redesigned speaker dimensions / acoustic axis /
//! cabinet-bottom height editing (#34).

use super::{commit_edit, object_index, parse_len, Controller};
use crate::{AppWindow, Planner};
use slint::ComponentHandle;
use sph_core::planner::{
    Mount, ObjectKind, RoomObject, CEILING_SOFFIT_DROP_M, CEILING_SOFFIT_SIZE_M, SPEAKER_DEPTH_RANGE_M,
    SPEAKER_HEIGHT_RANGE_M, SPEAKER_WIDTH_RANGE_M,
};
use std::cell::RefCell;
use std::rc::Rc;

fn is_reset_word(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    t.is_empty() || matches!(t.as_str(), "auto" | "default" | "reset")
}

/// Rename the listening seat (`idx == 0`), a speaker, or a room object. Empty text clears back to
/// the default generated name.
pub(super) fn apply_item_name(c: &mut Controller, idx: usize, raw: &str) -> bool {
    if idx == 0 {
        return c.layout.set_seat_name(raw);
    }
    if let Some(k) = object_index(&c.layout, idx) {
        return c.layout.set_object_name(k, raw);
    }
    c.layout.set_speaker_name(idx - 1, raw)
}

/// Convert a soffit bass trap between vertical corner (`0`) and horizontal ceiling–wall (`1`)
/// mounting while keeping its panel type, name, and disabled state intact.
pub(super) fn apply_soffit_mount(c: &mut Controller, idx: usize, mode: i32) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if o.kind != ObjectKind::Soffit {
        return false;
    }
    let want_ceiling = mode == 1;
    if o.is_ceiling_soffit() == want_ceiling {
        return false;
    }
    let room = c.layout.room;
    let next = if want_ceiling {
        let (len, depth) = CEILING_SOFFIT_SIZE_M;
        let cur_side = o.w.min(o.d).clamp(0.10, 1.0);
        let (w, d) = (len.min(room.width), cur_side.max(depth).min(room.length));
        let (cx, cy) = o.centre();
        RoomObject {
            mount: Mount::CeilingCorner,
            h: CEILING_SOFFIT_DROP_M.min(room.max_height()),
            bottom: None,
            w,
            d,
            x: cx - 0.5 * w,
            y: cy - 0.5 * d,
            ..o
        }
        .clamped(room)
    } else {
        let (dw, dd) = ObjectKind::Soffit.default_size();
        let (cx, cy) = o.centre();
        RoomObject {
            mount: Mount::Wall,
            h: 0.0,
            bottom: None,
            w: dw.min(room.width),
            d: dd.min(room.length),
            x: cx - 0.5 * dw,
            y: cy - 0.5 * dd,
            ..o
        }
        .clamped(room)
    };
    c.layout.objects[k] = next;
    next != o
}

/// Apply external cabinet dimensions `(height, width, depth)` to speaker item `idx` (and mirror
/// partner when `mirror_lock` is on). Preserves `support_z` when resizing a subwoofer or when
/// changing cabinet height.
pub(super) fn apply_speaker_dims(c: &mut Controller, idx: usize, h_text: &str, w_text: &str, d_text: &str) -> bool {
    if idx == 0 || object_index(&c.layout, idx).is_some() {
        return false;
    }
    let sp_idx = idx - 1;
    let Some(cur) = c.layout.speakers.get(sp_idx).copied() else { return false };
    let same_field = |text: &str, cur_v: f64| text.trim() == sph_core::units::field(cur_v);
    let new_h = if is_reset_word(h_text) {
        None
    } else if same_field(h_text, cur.cabinet_height()) {
        cur.cabinet_h_m
    } else {
        let Some(v) = parse_len(h_text, cur.cabinet_height(), SPEAKER_HEIGHT_RANGE_M.0, SPEAKER_HEIGHT_RANGE_M.1)
        else {
            return false;
        };
        Some(v)
    };
    let new_w = if is_reset_word(w_text) {
        None
    } else if same_field(w_text, cur.width()) {
        cur.cabinet_w_m
    } else {
        let Some(v) = parse_len(w_text, cur.width(), SPEAKER_WIDTH_RANGE_M.0, SPEAKER_WIDTH_RANGE_M.1) else {
            return false;
        };
        Some(v)
    };
    let new_d = if is_reset_word(d_text) {
        cur.cabinet_m
    } else {
        let Some(v) = parse_len(d_text, cur.depth(), SPEAKER_DEPTH_RANGE_M.0, SPEAKER_DEPTH_RANGE_M.1) else {
            return false;
        };
        v
    };
    let partner = c.mirror_lock.then(|| c.layout.mirror_of(sp_idx)).flatten();
    let room = c.layout.room;
    let before = c.layout.clone();
    for k in std::iter::once(sp_idx).chain(partner) {
        let sp = &mut c.layout.speakers[k];
        let prev_bot = sp.cabinet_bottom_z();
        let prev_support = sp.support_z();
        sp.cabinet_h_m = new_h;
        sp.cabinet_w_m = new_w;
        sp.cabinet_m = new_d;
        // Clamp acoustic offsets cleanly inside the updated baffle dimensions.
        let ax_lim = (0.5 * sp.width() - 0.01).max(0.0);
        sp.axis_x_m = sp.axis_x_m.filter(|v| v.is_finite()).map(|v| v.clamp(-ax_lim, ax_lim));
        let ch = sp.cabinet_height();
        let ay_hi = (ch - 0.02).max(0.02);
        let ay_lo = 0.02_f64.min(ay_hi);
        sp.axis_y_m = sp.axis_y_m.filter(|v| v.is_finite()).map(|v| v.clamp(ay_lo, ay_hi));
        let ceil = room.ceiling_height_at(sp.pos.x, sp.pos.y);
        if sp.role.is_sub() {
            sp.lift_to(prev_support, ceil);
        } else {
            sp.set_cabinet_bottom_z(prev_bot, ceil);
        }
        if sp.is_tower() && sp.woofer_z > sp.pos.z {
            sp.woofer_z = sp.pos.z.max(0.05);
        }
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

/// Apply baffle-relative acoustic axis offsets `(axis_x, axis_y)` and optional tower woofer
/// offset from cabinet bottom. Mirrors `axis_x` sign across the stereo partner when locked.
pub(super) fn apply_speaker_axis(
    c: &mut Controller,
    idx: usize,
    x_text: &str,
    y_text: &str,
    woofer_y_text: &str,
) -> bool {
    if idx == 0 || object_index(&c.layout, idx).is_some() {
        return false;
    }
    let sp_idx = idx - 1;
    let Some(cur) = c.layout.speakers.get(sp_idx).copied() else { return false };
    let ax_lim = (0.5 * cur.width() - 0.01).max(0.0);
    let same_field = |text: &str, cur_v: f64| text.trim() == sph_core::units::field(cur_v);
    let new_ax = if is_reset_word(x_text) {
        None
    } else if same_field(x_text, cur.axis_x()) {
        cur.axis_x_m
    } else {
        let Some(v) = parse_len(x_text, cur.axis_x(), -ax_lim, ax_lim) else { return false };
        (v.abs() >= 1e-4).then_some(v)
    };
    let ch = cur.cabinet_height();
    let ay_hi = (ch - 0.02).max(0.02);
    let ay_lo = 0.02_f64.min(ay_hi);
    let new_ay = if is_reset_word(y_text) {
        None
    } else if same_field(y_text, cur.below_driver()) {
        cur.axis_y_m
    } else {
        let Some(v) = parse_len(y_text, cur.below_driver(), ay_lo, ay_hi) else { return false };
        Some(v)
    };
    let new_woof = if !cur.is_tower() || woofer_y_text.trim().is_empty() {
        None
    } else if is_reset_word(woofer_y_text) {
        Some(None)
    } else {
        let Some(v) = parse_len(woofer_y_text, cur.woofer_offset_from_bottom(), 0.0, ch) else { return false };
        Some(Some(v))
    };
    let partner = c.mirror_lock.then(|| c.layout.mirror_of(sp_idx)).flatten();
    let room = c.layout.room;
    let before = c.layout.clone();
    for (n, k) in std::iter::once(sp_idx).chain(partner).enumerate() {
        let sp = &mut c.layout.speakers[k];
        let prev_bot = sp.cabinet_bottom_z();
        let mirror_sign = if n == 1 { -1.0 } else { 1.0 };
        let lim = (0.5 * sp.width() - 0.01).max(0.0);
        sp.axis_x_m = new_ax.map(|v| (v * mirror_sign).clamp(-lim, lim));
        let h = sp.cabinet_height();
        let hi = (h - 0.02).max(0.02);
        let lo = 0.02_f64.min(hi);
        sp.axis_y_m = new_ay.map(|v| v.clamp(lo, hi));
        let ceil = room.ceiling_height_at(sp.pos.x, sp.pos.y);
        sp.set_cabinet_bottom_z(prev_bot, ceil);
        if let Some(woof_opt) = new_woof {
            match woof_opt {
                None => sp.woofer_z = 0.0,
                Some(off) => sp.set_woofer_offset_from_bottom(off),
            }
        }
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

/// Set the mounting height from the floor to the bottom of the speaker cabinet.
pub(super) fn apply_speaker_bottom(c: &mut Controller, idx: usize, text: &str) -> bool {
    if idx == 0 || object_index(&c.layout, idx).is_some() {
        return false;
    }
    let sp_idx = idx - 1;
    let Some(cur) = c.layout.speakers.get(sp_idx).copied() else { return false };
    let room = c.layout.room;
    let ceil = room.ceiling_height_at(cur.pos.x, cur.pos.y);
    let max_bot = (ceil - cur.cabinet_height()).max(0.0);
    let bot = if is_reset_word(text) {
        0.0
    } else {
        let Some(v) = parse_len(text, cur.cabinet_bottom_z(), 0.0, max_bot) else { return false };
        v
    };
    let partner = c.mirror_lock.then(|| c.layout.mirror_of(sp_idx)).flatten();
    let before = c.layout.clone();
    for k in std::iter::once(sp_idx).chain(partner) {
        let sp = &mut c.layout.speakers[k];
        let sp_ceil = room.ceiling_height_at(sp.pos.x, sp.pos.y);
        sp.set_cabinet_bottom_z(bot, sp_ceil);
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

/// Register Slint callbacks for naming, ceiling–wall soffits, and speaker dims/axis/bottom edits.
pub(super) fn connect_speaker_and_name_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_ceiling_soffit(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, |c| {
                let soffit = c.layout.new_ceiling_soffit();
                c.layout.objects.push(soffit);
                let idx = super::object_item(&c.layout, c.layout.objects.len() - 1);
                c.selection.select_single(idx);
                true
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_name_entered(move |idx, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(i) = usize::try_from(idx) {
                commit_edit(&ctrl, None, move |c| apply_item_name(c, i, text.as_str()));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_soffit_mount_chosen(move |idx, mode| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(i) = usize::try_from(idx) {
                commit_edit(&ctrl, None, move |c| apply_soffit_mount(c, i, mode));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_speaker_dims_entered(move |idx, h, w, d| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(i) = usize::try_from(idx) {
                commit_edit(&ctrl, None, move |c| apply_speaker_dims(c, i, h.as_str(), w.as_str(), d.as_str()));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_speaker_axis_entered(move |idx, ax, ay, wy| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(i) = usize::try_from(idx) {
                commit_edit(&ctrl, None, move |c| apply_speaker_axis(c, i, ax.as_str(), ay.as_str(), wy.as_str()));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_speaker_bottom_entered(move |idx, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(i) = usize::try_from(idx) {
                commit_edit(&ctrl, None, move |c| apply_speaker_bottom(c, i, text.as_str()));
            }
        });
    }
}
