//! Speaker cabinet vertical geometry, stand mount configuration, and surface elevation ("lift").

use super::{Layout, ObjectKind, PlannedSpeaker, RoomObject};

/// Vertical distance from a bookshelf / stand-mount speaker's cabinet bottom to its tweeter, m.
pub const BOOKSHELF_BELOW_TWEETER_M: f64 = 0.26;
/// Vertical distance from a floor-standing tower's cabinet bottom to its tweeter, m.
pub const TOWER_BELOW_TWEETER_M: f64 = 1.00;
/// Vertical distance from a main speaker's tweeter to the top of its cabinet, m.
pub const MAIN_ABOVE_TWEETER_M: f64 = 0.135;
/// Minimum non-zero custom stand height, m.
pub const STAND_HEIGHT_MIN_M: f64 = 0.02;
/// Maximum custom stand height, m.
pub const STAND_HEIGHT_MAX_M: f64 = 2.00;
/// Allowed external speaker cabinet width range, m.
pub const SPEAKER_WIDTH_RANGE_M: (f64, f64) = (0.05, 1.50);
/// Allowed external speaker cabinet depth range, m.
pub const SPEAKER_DEPTH_RANGE_M: (f64, f64) = (0.05, 1.50);
/// Allowed external speaker cabinet height range, m.
pub const SPEAKER_HEIGHT_RANGE_M: (f64, f64) = (0.08, 2.50);
/// Default desktop stand / riser height when enabling a custom stand on an elevated surface, m.
pub const DEFAULT_DESKTOP_STAND_M: f64 = 0.15;
/// Default floor stand height when enabling a custom stand on the floor, m.
pub const DEFAULT_FLOOR_STAND_M: f64 = 0.65;

/// Tolerance when checking whether a speaker rests on top of a desk or cabinet, m.
pub const SUPPORT_SURFACE_TOL_M: f64 = 0.01;

impl PlannedSpeaker {
    /// Total vertical height of the speaker cabinet, m (uses `cabinet_h_m` when set).
    pub fn cabinet_height(&self) -> f64 {
        if let Some(h) = self.cabinet_h_m.filter(|v| v.is_finite() && *v > 0.0) {
            h.clamp(SPEAKER_HEIGHT_RANGE_M.0, SPEAKER_HEIGHT_RANGE_M.1)
        } else if self.role.is_sub() {
            self.depth()
        } else if self.is_tower() {
            TOWER_BELOW_TWEETER_M + super::MAIN_ABOVE_TWEETER_M
        } else {
            BOOKSHELF_BELOW_TWEETER_M + super::MAIN_ABOVE_TWEETER_M
        }
    }

    /// Horizontal acoustic-axis offset on the front baffle from cabinet centre (`+` = right), m.
    pub fn axis_x(&self) -> f64 {
        let lim = (0.5 * self.width() - 0.01).max(0.0);
        self.axis_x_m.filter(|v| v.is_finite()).map(|v| v.clamp(-lim, lim)).unwrap_or(0.0)
    }

    /// Vertical distance from the cabinet bottom to the driver reference point (`pos.z`), m.
    pub fn below_driver(&self) -> f64 {
        let h = self.cabinet_height();
        let hi = (h - 0.02).max(0.02);
        let lo = 0.02_f64.min(hi);
        if let Some(y) = self.axis_y_m.filter(|v| v.is_finite()) {
            return y.clamp(lo, hi);
        }
        if self.role.is_sub() {
            0.5 * h
        } else if self.cabinet_h_m.is_some_and(|v| v.is_finite() && v > 0.0) {
            if h >= 0.25 {
                (h - super::MAIN_ABOVE_TWEETER_M).clamp(lo, hi)
            } else {
                (0.66 * h).clamp(lo, hi)
            }
        } else if self.is_tower() {
            TOWER_BELOW_TWEETER_M
        } else {
            BOOKSHELF_BELOW_TWEETER_M
        }
    }

    /// Tower woofer height measured above the bottom of the cabinet, m.
    pub fn woofer_offset_from_bottom(&self) -> f64 {
        (self.bass_z() - self.cabinet_bottom_z()).clamp(0.0, self.cabinet_height())
    }

    /// Set a tower speaker's woofer height relative to the cabinet bottom, m.
    pub fn set_woofer_offset_from_bottom(&mut self, offset_m: f64) {
        if !self.is_tower() || !offset_m.is_finite() {
            return;
        }
        let max_off = (self.pos.z - self.cabinet_bottom_z()).max(0.02).min(self.cabinet_height());
        let off = offset_m.clamp(0.0, max_off);
        self.woofer_z = (self.cabinet_bottom_z() + off).clamp(0.05, self.pos.z.max(0.05));
    }

    /// Set the height of the bottom of the speaker cabinet above the floor, m.
    ///
    /// Keeps the acoustic axis and any tower woofer synced with the cabinet:
    /// - Auto stand-mount: adjusts `pos.z` so the auto floor stand reaches `target_bottom_z`.
    /// - Custom stand-mount: lifts the stand base when raising above the stand height, or clamps
    ///   the stand down when lowering below it.
    /// - No stand / tower / sub: sets `support_z` directly.
    pub fn set_cabinet_bottom_z(&mut self, target_bottom_z: f64, ceiling: f64) {
        if !target_bottom_z.is_finite() {
            return;
        }
        let max_bot = (ceiling - self.cabinet_height()).max(0.0);
        let bot = target_bottom_z.clamp(0.0, max_bot);
        let max_z = (ceiling - 0.05).max(0.05);
        let new_z = (bot + self.below_driver()).clamp(0.05, max_z);
        let dz = new_z - self.pos.z;
        self.pos.z = new_z;
        if self.is_tower() && self.woofer_z.is_finite() && self.woofer_z > 0.0 {
            self.woofer_z = (self.woofer_z + dz).clamp(0.05, self.pos.z.max(0.05));
        }
        if let Some(sh) = self.stand_height_m.filter(|v| v.is_finite()) {
            if bot < sh {
                self.stand_height_m = Some(bot.max(0.0));
            }
        }
    }

    /// Height of the bottom of the speaker cabinet above the floor, m.
    pub fn cabinet_bottom_z(&self) -> f64 {
        (self.pos.z - self.below_driver()).max(0.0)
    }

    /// Whether this speaker currently has a stand mount beneath its cabinet.
    /// Towers and subwoofers never have a stand mount.
    pub fn has_stand(&self) -> bool {
        !self.role.is_sub() && !self.is_tower() && !self.stand_disabled
    }

    /// Clamped explicit custom stand height in metres (`None` when auto-to-floor or stand disabled).
    pub fn clamped_stand_height_m(&self) -> Option<f64> {
        if !self.has_stand() {
            return None;
        }
        self.stand_height_m.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, STAND_HEIGHT_MAX_M))
    }

    /// Effective physical height of the stand beneath the cabinet, m (`0.0` when disabled, tower, or sub).
    pub fn stand_height(&self) -> f64 {
        if !self.has_stand() {
            return 0.0;
        }
        let cab_bot = self.cabinet_bottom_z();
        match self.clamped_stand_height_m() {
            Some(h) => h.min(cab_bot),
            None => cab_bot,
        }
    }

    /// Height of the lowest point of the speaker assembly above the floor, m:
    /// bottom of the stand when mounted on a stand, otherwise bottom of the cabinet.
    ///
    /// `0.0` means resting on the floor; `0.75` means resting on a 75 cm desk/table/cabinet.
    pub fn support_z(&self) -> f64 {
        (self.cabinet_bottom_z() - self.stand_height()).max(0.0)
    }

    /// Maximum elevation (`support_z`) that keeps the cabinet (and any custom stand) under `ceiling`, m.
    pub fn max_support_z(&self, ceiling: f64) -> f64 {
        let stand_h = self.clamped_stand_height_m().unwrap_or(0.0);
        (ceiling - self.cabinet_height() - stand_h).max(0.0)
    }

    /// Maximum custom stand height that fits between `support_z()` and `ceiling`, m.
    pub fn max_stand_height(&self, ceiling: f64) -> f64 {
        (ceiling - self.cabinet_height() - self.support_z()).clamp(0.0, STAND_HEIGHT_MAX_M)
    }

    /// Copy of `self` moved to `pos`, shifting any explicit tower `woofer_z` by `pos.z - self.pos.z`.
    pub fn at_pos(&self, pos: crate::room::Point3) -> Self {
        let mut out = Self { pos, ..*self };
        if out.is_tower() && out.woofer_z.is_finite() && out.woofer_z > 0.0 {
            out.woofer_z = (out.woofer_z + (pos.z - self.pos.z)).clamp(0.05, pos.z.max(0.05));
        }
        out
    }

    /// Apply a vertical shift to `pos.z`, moving any custom tower `woofer_z` by the same delta.
    pub fn shift_z_by(&mut self, dz: f64, ceiling: f64) {
        if !dz.is_finite() {
            return;
        }
        let max_z = (ceiling - 0.05).max(0.05);
        let new_z = (self.pos.z + dz).clamp(0.05, max_z);
        let actual_dz = new_z - self.pos.z;
        self.pos.z = new_z;
        if self.is_tower() && self.woofer_z.is_finite() && self.woofer_z > 0.0 {
            self.woofer_z = (self.woofer_z + actual_dz).clamp(0.05, self.pos.z.max(0.05));
        }
        if let Some(sh) = self.stand_height_m.filter(|v| v.is_finite()) {
            self.stand_height_m = Some(sh.clamp(0.0, self.cabinet_bottom_z()));
        }
    }

    /// Lift or lower the speaker so its assembly base (`support_z`) sits at `target_support_z`, m.
    ///
    /// - For a `StandMount` currently using an auto floor stand (`!stand_disabled && stand_height_m.is_none()`),
    ///   lifting off the floor (`target_support_z > 0`) disables the floor stand so the cabinet rests directly
    ///   on the elevated surface (the user can still add a custom desktop stand on top afterwards).
    /// - For a `Tower` with a custom `woofer_z`, the woofer height shifts by the same vertical delta.
    pub fn lift_to(&mut self, target_support_z: f64, ceiling: f64) {
        if !target_support_z.is_finite() {
            return;
        }
        let target = target_support_z.max(0.0);
        if !self.role.is_sub()
            && !self.is_tower()
            && !self.stand_disabled
            && self.stand_height_m.is_none()
            && target > 1e-4
        {
            self.stand_disabled = true;
        }
        let stand_h = self.clamped_stand_height_m().unwrap_or(0.0);
        let max_sup = (ceiling - self.cabinet_height() - stand_h).max(0.0);
        let sup = target.clamp(0.0, max_sup);
        let max_z = (ceiling - 0.05).max(0.05);
        let new_z = (sup + stand_h + self.below_driver()).clamp(0.05, max_z);
        let dz = new_z - self.pos.z;
        self.pos.z = new_z;
        if self.is_tower() && self.woofer_z.is_finite() && self.woofer_z > 0.0 {
            self.woofer_z = (self.woofer_z + dz).clamp(0.05, self.pos.z.max(0.05));
        }
    }

    /// Switch a `StandMount` speaker back to an auto floor stand reaching from the floor to the cabinet.
    pub fn set_stand_auto(&mut self) {
        if self.role.is_sub() || self.is_tower() {
            return;
        }
        self.stand_disabled = false;
        self.stand_height_m = None;
    }

    /// Set a custom stand height (m) for a `StandMount` speaker while keeping its base (`support_z`)
    /// anchored on its current floor or desktop surface.
    pub fn set_stand_height(&mut self, height_m: f64, ceiling: f64) {
        if self.role.is_sub() || self.is_tower() || !height_m.is_finite() {
            return;
        }
        let sup = self.support_z();
        let max_h = (ceiling - self.cabinet_height() - sup).clamp(0.0, STAND_HEIGHT_MAX_M);
        let h = height_m.clamp(0.0, max_h);
        let max_z = (ceiling - 0.05).max(0.05);
        if h < 0.005 {
            self.stand_disabled = true;
            self.stand_height_m = None;
            self.pos.z = (sup + self.below_driver()).clamp(0.05, max_z);
        } else {
            self.stand_disabled = false;
            self.stand_height_m = Some(h);
            self.pos.z = (sup + h + self.below_driver()).clamp(0.05, max_z);
        }
    }

    /// Switch a `StandMount` speaker into custom-stand mode with a sensible initial stand height:
    /// preserves the current stand height when coming from auto mode, or picks a desktop stand
    /// (15 cm) when elevated and a floor stand (65 cm) when on the floor.
    pub fn set_stand_custom_default(&mut self, ceiling: f64) {
        if self.role.is_sub() || self.is_tower() {
            return;
        }
        if !self.stand_disabled && self.stand_height_m.is_none() {
            let h =
                self.stand_height().clamp(STAND_HEIGHT_MIN_M, self.max_stand_height(ceiling).max(STAND_HEIGHT_MIN_M));
            self.stand_height_m = Some(h);
            return;
        }
        if self.stand_disabled {
            let default_h = if self.support_z() > 0.05 { DEFAULT_DESKTOP_STAND_M } else { DEFAULT_FLOOR_STAND_M };
            self.set_stand_height(default_h, ceiling);
        }
    }

    /// Disable the stand mount on a `StandMount` speaker.
    ///
    /// - If coming from a custom stand on an elevated surface (`support_z > 5 cm`), removes the stand
    ///   and rests the cabinet directly on that surface.
    /// - Otherwise, if `surface_under_z` is `Some(z)` (e.g. a desk directly beneath the speaker),
    ///   rests the cabinet cleanly on `z`; else removes the stand in place (wall/shelf mount).
    pub fn disable_stand(&mut self, surface_under_z: Option<f64>, ceiling: f64) {
        if self.role.is_sub() || self.is_tower() {
            return;
        }
        let was_custom_elevated = !self.stand_disabled && self.stand_height_m.is_some() && self.support_z() > 0.05;
        let sup = self.support_z();
        self.stand_disabled = true;
        self.stand_height_m = None;
        let max_z = (ceiling - 0.05).max(0.05);
        if was_custom_elevated {
            self.pos.z = (sup + self.below_driver()).clamp(0.05, max_z);
        } else if let Some(sz) = surface_under_z.filter(|v| v.is_finite() && *v >= 0.0) {
            let max_sup = (ceiling - self.cabinet_height()).max(0.0);
            self.pos.z = (sz.min(max_sup) + self.below_driver()).clamp(0.05, max_z);
        }
    }
}

impl Layout {
    /// Clamped top height (m) of object `o` inside this room, matching `acoustics::Scene` and 3D view.
    pub fn object_top_z(&self, o: &RoomObject) -> f64 {
        let c = o.clamped(self.room);
        let max_h = self.room.min_ceiling_over_rect(c.x, c.y, c.x + c.w, c.y + c.d);
        c.height().min((max_h - 0.05).max(0.05))
    }

    /// Active desk or cabinet whose footprint covers speaker `sp_idx` (within 5 cm margin), if any.
    pub fn supporting_object_under(&self, sp_idx: usize) -> Option<(usize, &RoomObject)> {
        let sp = self.speakers.get(sp_idx)?;
        self.objects
            .iter()
            .enumerate()
            .filter(|(_, o)| !o.disabled && o.kind.supports_speaker() && o.gap(sp.pos.x, sp.pos.y) <= 0.05)
            .max_by(|(_, a), (_, b)| self.object_top_z(a).total_cmp(&self.object_top_z(b)))
    }

    /// Best desk or cabinet in the room to offer as a 1-click "On Desk / On Cabinet" lift target
    /// for speaker `sp_idx`: prefers one directly underneath, otherwise the nearest active one.
    pub fn suggested_support_surface(&self, sp_idx: usize) -> Option<(usize, ObjectKind, f64)> {
        let sp = self.speakers.get(sp_idx)?;
        if let Some((k, o)) = self.supporting_object_under(sp_idx) {
            return Some((k, o.kind, self.object_top_z(o)));
        }
        self.objects
            .iter()
            .enumerate()
            .filter(|(_, o)| !o.disabled && o.kind.supports_speaker())
            .min_by(|(_, a), (_, b)| a.gap(sp.pos.x, sp.pos.y).total_cmp(&b.gap(sp.pos.x, sp.pos.y)))
            .map(|(k, o)| (k, o.kind, self.object_top_z(o)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::Role;
    use crate::planner::{
        analyze, blocked_by_objects, heatmap, side_heatmap, LayoutPreset, MapKind, MapMask, SpeakerKind,
        TOWER_WOOFER_Z_M,
    };
    use crate::room::{Point3, RoomDims};
    use std::sync::atomic::AtomicBool;

    fn living_room() -> RoomDims {
        RoomDims::new(4.5, 6.0, 2.6)
    }

    fn value_at_best(hm: &crate::planner::Heatmap, room: RoomDims) -> f64 {
        let (bx, by) = hm.best.expect("best cell");
        let i = ((bx / room.width) * hm.nx as f64).floor().clamp(0.0, (hm.nx - 1) as f64) as usize;
        let j = ((by / room.length) * hm.ny as f64).floor().clamp(0.0, (hm.ny - 1) as f64) as usize;
        hm.values[j * hm.nx + i]
    }

    #[test]
    fn stand_mount_auto_custom_and_disabled_geometry() {
        let mut sp = PlannedSpeaker::new(Role::Left, Point3::new(1.2, 0.8, 1.0));
        assert!(sp.has_stand());
        assert!((sp.cabinet_bottom_z() - 0.74).abs() < 1e-9);
        assert!((sp.stand_height() - 0.74).abs() < 1e-9);
        assert!(sp.support_z().abs() < 1e-9);

        // Disabling auto floor stand without a surface underneath removes stand in place.
        sp.disable_stand(None, 2.6);
        assert!(!sp.has_stand());
        assert_eq!(sp.stand_height(), 0.0);
        assert!((sp.pos.z - 1.0).abs() < 1e-9);
        assert!((sp.support_z() - 0.74).abs() < 1e-9);

        // Lifting onto a 75 cm desk places cabinet bottom flush at 0.75 m.
        sp.lift_to(0.75, 2.6);
        assert!((sp.support_z() - 0.75).abs() < 1e-9);
        assert!((sp.cabinet_bottom_z() - 0.75).abs() < 1e-9);
        assert!((sp.pos.z - (0.75 + BOOKSHELF_BELOW_TWEETER_M)).abs() < 1e-9);

        // Enabling custom stand while elevated adds a 15 cm desktop riser ON the desk.
        sp.set_stand_custom_default(2.6);
        assert!(sp.has_stand());
        assert!((sp.stand_height() - DEFAULT_DESKTOP_STAND_M).abs() < 1e-9);
        assert!((sp.support_z() - 0.75).abs() < 1e-9);
        assert!((sp.pos.z - (0.75 + DEFAULT_DESKTOP_STAND_M + BOOKSHELF_BELOW_TWEETER_M)).abs() < 1e-9);

        // Adjusting stand height keeps support_z anchored on the desk.
        sp.set_stand_height(0.22, 2.6);
        assert!((sp.support_z() - 0.75).abs() < 1e-9);
        assert!((sp.stand_height() - 0.22).abs() < 1e-9);
        assert!((sp.pos.z - (0.75 + 0.22 + BOOKSHELF_BELOW_TWEETER_M)).abs() < 1e-9);

        // Disabling the elevated desktop stand lowers the speaker back onto the desk surface.
        sp.disable_stand(None, 2.6);
        assert!(!sp.has_stand());
        assert!((sp.support_z() - 0.75).abs() < 1e-9);
        assert!((sp.pos.z - (0.75 + BOOKSHELF_BELOW_TWEETER_M)).abs() < 1e-9);

        // Switching back to auto floor stand extends stand to floor.
        sp.set_stand_auto();
        assert!(sp.has_stand());
        assert!(sp.stand_height_m.is_none());
        assert!(sp.support_z().abs() < 1e-9);
        assert!((sp.stand_height() - 0.75).abs() < 1e-9);

        // Lifting directly from auto floor stand onto a 75 cm desk disables the floor stand cleanly.
        sp.pos.z = 1.0;
        sp.lift_to(0.75, 2.6);
        assert!(sp.stand_disabled);
        assert!((sp.support_z() - 0.75).abs() < 1e-9);
        assert!((sp.pos.z - (0.75 + BOOKSHELF_BELOW_TWEETER_M)).abs() < 1e-9);

        // Setting stand height to 0 disables stand cleanly.
        sp.set_stand_height(0.15, 2.6);
        sp.set_stand_height(0.0, 2.6);
        assert!(sp.stand_disabled);
        assert!((sp.support_z() - 0.75).abs() < 1e-9);

        // Ceiling clamping keeps cabinet top inside the room.
        sp.lift_to(5.0, 2.6);
        assert!(sp.pos.z + sp.top_clearance() <= 2.6 + 1e-9);
    }

    #[test]
    fn lifted_tower_moves_tweeter_and_woofers_together_and_agrees_with_heatmaps() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.seat.y = 3.0;
        for sp in &mut lay.speakers {
            sp.kind = SpeakerKind::Tower;
        }
        assert!(lay.speakers[0].support_z().abs() < 1e-9);
        assert!((lay.speakers[0].bass_z() - TOWER_WOOFER_Z_M).abs() < 1e-9);
        let floor_a = analyze(&lay);

        // Lift both towers onto a 75 cm table.
        for sp in &mut lay.speakers {
            sp.lift_to(0.75, lay.room.height);
        }
        assert!((lay.speakers[0].support_z() - 0.75).abs() < 1e-9);
        assert!((lay.speakers[0].pos.z - 1.75).abs() < 1e-9);
        assert!((lay.speakers[0].bass_z() - (0.75 + TOWER_WOOFER_Z_M)).abs() < 1e-9);

        let lifted_a = analyze(&lay);
        // Modal bass, floor distance, and floor-bounce frequency must all reflect the lifted woofers.
        assert_ne!(floor_a.curve, lifted_a.curve);
        assert!((lifted_a.boundaries[0].floor_m - 1.15).abs() < 1e-6);
        assert!(
            lifted_a.boundaries[0].floor_hz < floor_a.boundaries[0].floor_hz - 100.0,
            "lifted tower floor bounce should drop in frequency: floor={:.1} Hz vs lifted={:.1} Hz",
            floor_a.boundaries[0].floor_hz,
            lifted_a.boundaries[0].floor_hz
        );

        // Fast seat & speaker heatmaps must agree exactly with `analyze` for lifted towers.
        let cancel = AtomicBool::new(false);
        let seat_hm = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
        let mut at_seat = lay.clone();
        (at_seat.seat.x, at_seat.seat.y) = seat_hm.best.unwrap();
        assert!((value_at_best(&seat_hm, lay.room) - analyze(&at_seat).scores.overall / 100.0).abs() < 1e-6);

        let sp_hm = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
        let mut at_sp = lay.clone();
        (at_sp.speakers[0].pos.x, at_sp.speakers[0].pos.y) = sp_hm.best.unwrap();
        let m = lay.mirror_point(at_sp.speakers[0].pos);
        (at_sp.speakers[1].pos.x, at_sp.speakers[1].pos.y) = (m.x, m.y);
        assert!((value_at_best(&sp_hm, lay.room) - analyze(&at_sp).scores.overall / 100.0).abs() < 1e-6);

        // Side heatmap must stay finite across all in-room cells.
        let side_hm = side_heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 3.0, &cancel).unwrap();
        assert!(side_hm.values.iter().any(|v| v.is_finite()));

        // Custom tower woofer_z shifts cleanly when lifting up and back down.
        let mut custom = PlannedSpeaker::new(Role::Left, Point3::new(1.0, 1.0, 1.0));
        custom.kind = SpeakerKind::Tower;
        custom.woofer_z = 0.55;
        custom.lift_to(0.75, 2.6);
        assert!((custom.pos.z - 1.75).abs() < 1e-9);
        assert!((custom.woofer_z - 1.30).abs() < 1e-9);
        assert!((custom.bass_z() - 1.30).abs() < 1e-9);
        custom.lift_to(0.0, 2.6);
        assert!((custom.pos.z - 1.0).abs() < 1e-9);
        assert!((custom.woofer_z - 0.55).abs() < 1e-9);
    }

    #[test]
    fn lifted_subwoofer_updates_support_z_and_modal_bass() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let sub_idx = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
        let a_floor = analyze(&lay);

        lay.speakers[sub_idx].lift_to(0.70, lay.room.height);
        assert!((lay.speakers[sub_idx].support_z() - 0.70).abs() < 1e-9);
        assert!((lay.speakers[sub_idx].pos.z - (0.70 + 0.5 * lay.speakers[sub_idx].depth())).abs() < 1e-9);
        let a_lifted = analyze(&lay);
        assert_ne!(a_floor.curve, a_lifted.curve);
    }

    #[test]
    fn desktop_and_lifted_speakers_allowed_on_desk_and_cabinet_while_floor_stands_stay_blocked() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        let sp0 = lay.speakers[0].pos;
        lay.objects.push(RoomObject::new(ObjectKind::Desk, sp0.x, sp0.y)); // h = 0.75 m

        // Default floor-stand bookshelf is blocked by the desk.
        assert!(blocked_by_objects(&lay));
        assert!(MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap().margin(sp0.x, sp0.y) < 0.0);

        // Stand disabled + sitting on the 75 cm desk: allowed on the desk!
        lay.speakers[0].lift_to(0.75, lay.room.height);
        assert!(lay.speakers[0].stand_disabled);
        assert!(!blocked_by_objects(&lay), "desktop speaker sitting on desk must not be blocked");
        assert!(MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap().margin(sp0.x, sp0.y) >= 0.0);

        // Adding a 15 cm desktop stand on top of the desk: still allowed on the desk!
        lay.speakers[0].set_stand_height(0.15, lay.room.height);
        assert!((lay.speakers[0].support_z() - 0.75).abs() < 1e-9);
        assert!(!blocked_by_objects(&lay), "desktop speaker on desktop stand must not be blocked");

        // Raising the desk into a tall standing desk (1.15 m) blocks the speaker at 0.75 m again.
        lay.objects[0].h = 1.15;
        assert!(blocked_by_objects(&lay), "desk taller than speaker support_z must block");
        lay.objects[0].h = 0.0; // back to 0.75 m

        // Floor tower is blocked by a cabinet; lifted tower onto the cabinet is allowed!
        lay.objects[0] = RoomObject::new(ObjectKind::Cabinet, sp0.x, sp0.y); // h = 0.90 m
        lay.speakers[0] = PlannedSpeaker::new(Role::Left, Point3::new(sp0.x, sp0.y, 1.0));
        lay.speakers[0].kind = SpeakerKind::Tower;
        assert!(blocked_by_objects(&lay), "floor tower must be blocked by cabinet");
        lay.speakers[0].lift_to(0.90, lay.room.height);
        assert!(!blocked_by_objects(&lay), "lifted tower sitting on cabinet must not be blocked");
        assert!(MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap().margin(sp0.x, sp0.y) >= 0.0);

        // Non-supporting furniture (Bed) still blocks lifted speakers.
        lay.objects[0] = RoomObject::new(ObjectKind::Bed, sp0.x, sp0.y);
        assert!(blocked_by_objects(&lay), "bed must still block lifted speakers");
    }

    #[test]
    fn mount_fields_serde_roundtrip_and_legacy_json_compatibility() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.speakers[0].stand_disabled = true;
        lay.speakers[1].stand_height_m = Some(0.15);

        let json = serde_json::to_string(&lay).unwrap();
        let back: Layout = serde_json::from_str(&json).unwrap();
        assert!(back.speakers[0].stand_disabled);
        assert_eq!(back.speakers[0].stand_height_m, None);
        assert!(!back.speakers[1].stand_disabled);
        assert_eq!(back.speakers[1].stand_height_m, Some(0.15));

        // Legacy layout JSON without the new fields deserializes with defaults.
        let stripped = json
            .replace("\"stand_disabled\":true,", "")
            .replace("\"stand_disabled\":false,", "")
            .replace(",\"stand_disabled\":true", "")
            .replace(",\"stand_disabled\":false", "")
            .replace("\"stand_height_m\":null,", "")
            .replace("\"stand_height_m\":0.15,", "")
            .replace(",\"stand_height_m\":null", "")
            .replace(",\"stand_height_m\":0.15", "");
        let legacy: Layout = serde_json::from_str(&stripped).unwrap();
        assert!(!legacy.speakers[0].stand_disabled);
        assert_eq!(legacy.speakers[0].stand_height_m, None);
        assert!(!legacy.speakers[1].stand_disabled);
        assert_eq!(legacy.speakers[1].stand_height_m, None);
    }
}
