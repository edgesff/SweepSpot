//! Layout presets, geometry edits, speaker mirroring, and furniture-aware auto-placement.

use super::*;
use crate::channels::Role;
use crate::room::{Point3, RoomDims, SlopeWall};
use std::f64::consts::SQRT_2;

impl Default for Layout {
    /// Stereo + sub in a 4.5 × 6 m living room.
    fn default() -> Self {
        Self::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub)
    }
}

impl Layout {
    /// A sensible starting point: `preset` in `room` (speakers ~1/4 of the width in from the
    /// side walls and ~0.8 m from the front wall, seat on the centre line at 38 % from the back
    /// wall, subs/center/surrounds where a typical guide would put them).
    pub fn preset(room: RoomDims, preset: LayoutPreset) -> Self {
        let room = room.normalized();
        let [rx0, ry0, rx1, ry1] = room.main_rect();
        let w = (rx1 - rx0).max(0.5);
        let l = (ry1 - ry0).max(0.5);
        let h = room.mean_height();

        // 38 % rule measured from the back of the main wing (62 % from the front).
        let seat = Point3::new(rx0 + w * 0.5, ry0 + l * 0.62, 1.1_f64.min((h - 0.1).max(0.1)));
        let y_main = ry0 + 0.8_f64.min(l * 0.25);
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let y_sub = ry0 + 0.35_f64.min(l * 0.15);
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));

        let left = PlannedSpeaker::new(Role::Left, Point3::new(rx0 + w * 0.25, y_main, z_main));
        let right = PlannedSpeaker::new(Role::Right, Point3::new(rx0 + w * 0.75, y_main, z_main));
        let single_sub =
            PlannedSpeaker::new(Role::Sub, Point3::new((rx0 + w * 0.5 - 0.5).max(rx0 + 0.25), y_sub, z_sub));

        let speakers = match preset {
            LayoutPreset::Stereo => vec![left, right],
            LayoutPreset::StereoSub => vec![left, right, single_sub],
            LayoutPreset::StereoTwoSubs => vec![
                left,
                right,
                PlannedSpeaker::new(Role::Sub, Point3::new(rx0 + w * 0.5, y_sub, z_sub)),
                PlannedSpeaker::new(Role::Sub, Point3::new(rx0 + w * 0.5, ry1 - (y_sub - ry0), z_sub)),
            ],
            LayoutPreset::Surround51 => {
                let y_center = ry0 + 0.6_f64.min(l * 0.2);
                let z_center = 0.9_f64.min((h - 0.1).max(0.1));
                let x_sl = rx0 + 0.35_f64.min(w * 0.15);
                let dx = (seat.x - x_sl).max(0.0);
                // ±100° from straight ahead (0°) = 10° behind the seat line.
                let y_sur = (seat.y + dx * 10.0_f64.to_radians().tan()).min(ry1 - 0.2);
                let z_sur = 1.2_f64.min((h - 0.1).max(0.1));
                vec![
                    left,
                    right,
                    PlannedSpeaker::new(Role::Center, Point3::new(rx0 + w * 0.5, y_center, z_center)),
                    single_sub,
                    PlannedSpeaker::new(Role::SurroundLeft, Point3::new(x_sl, y_sur, z_sur)),
                    PlannedSpeaker::new(Role::SurroundRight, Point3::new(rx1 - (x_sl - rx0), y_sur, z_sur)),
                ]
            }
        };

        let mut layout = Self {
            room,
            seat,
            seat_pinned: false,
            seat_style: SeatStyle::Seat,
            speakers,
            area: 1,
            seat_weights: default_seat_weights(),
            crossover_hz: 80.0,
            auto_crossover: false,
            crossover_mode: CrossoverFilterMode::Lr24Both,
            auto_align_subs: true,
            sub_use_delay: true,
            eq: EqPlan::None,
            bass_shelf_db: DEFAULT_BASS_SHELF_DB,
            rating_limits: RatingFreqLimits::default(),
            rt60_s: 0.4,
            objects: Vec::new(),
            panels: Vec::new(),
            panel_types: Vec::new(),
            floor_covering: crate::floor_covering::FloorCovering::Hard,
            set_aside: Vec::new(),
            seat_name: String::new(),
            names: std::collections::BTreeMap::new(),
        };
        layout.clamp_into_room();
        layout
    }

    /// Index of the mirror partner of speaker `i` (Left ↔ Right, etc.), if present.
    pub fn mirror_of(&self, i: usize) -> Option<usize> {
        let sp = self.speakers.get(i)?;
        let target = sp.role.mirror()?;
        let ideal = self.mirror_point(sp.pos);
        self.speakers
            .iter()
            .enumerate()
            .filter(|&(j, s)| j != i && s.role == target)
            .min_by(|(_, a), (_, b)| {
                let da = (a.pos.x - ideal.x).hypot(a.pos.y - ideal.y);
                let db = (b.pos.x - ideal.x).hypot(b.pos.y - ideal.y);
                da.total_cmp(&db)
            })
            .map(|(j, _)| j)
    }

    /// Direction the listener faces (unit vector in the floor plane): toward the middle of Left
    /// and Right (or of the front speakers), so the seat may sit anywhere relative to them,
    /// including in front of them or level with them. See [`listener_facing`].
    pub fn facing(&self) -> (f64, f64) {
        listener_facing(self.seat, &self.speakers)
    }

    /// The mirror axis runs through the seat along [`Layout::facing`] snapped to the nearest
    /// 45°, so a layout facing a wall mirrors exactly as before and one aimed into a corner
    /// mirrors about the corner's diagonal.
    pub fn mirror_axis(&self) -> (f64, f64) {
        snap8(self.facing())
    }

    /// `p` mirrored about the mirror axis (height kept).
    pub fn mirror_point(&self, p: Point3) -> Point3 {
        reflect(self.seat, self.mirror_axis(), p)
    }

    /// Which wall or corner the listener faces (the facing snapped to 45°).
    pub fn anchor(&self) -> Anchor {
        Anchor::from_dir(self.mirror_axis())
    }

    /// Rearrange the seat and the main speakers to face `anchor`: along a wall (speakers in
    /// front of it, seat at 38 % from the opposite wall) or into a corner (one speaker near each
    /// of its two walls, the pair on a line at 45° to both, the seat on the corner's diagonal
    /// at the apex of a 60° triangle). Centre, surrounds and rears go to their usual angles
    /// around the seat; subwoofers and extra full-range speakers stay where they are.
    pub fn arrange(&self, anchor: Anchor) -> Layout {
        let room = self.room.normalized();
        let (w, l) = (room.width, room.length);
        let d = anchor.dir();
        let n = (-d.0, -d.1); // from the anchor into the room
        let lv = left_of(d);

        // Pick the best interior rectangle for L/U-shaped rooms so speakers and seat never land
        // inside a missing cutout (for rectangular rooms this is simply `[0, 0, w, l]`).
        let main = room.main_rect();
        let rect_area = |r: &[f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
        let main_area = rect_area(&main);
        let rects = room.maximal_rects();
        let [rx0, ry0, rx1, ry1] = match anchor.wall() {
            Some(wall) => rects
                .iter()
                .copied()
                .filter(|r| match wall {
                    Wall::Front => r[1] <= 1e-6,
                    Wall::Back => (r[3] - l).abs() <= 1e-6,
                    Wall::Left => r[0] <= 1e-6,
                    Wall::Right => (r[2] - w).abs() <= 1e-6,
                })
                .filter(|r| rect_area(r) >= 0.75 * main_area)
                .max_by(|a, b| rect_area(a).total_cmp(&rect_area(b)))
                .unwrap_or(main),
            None => {
                let cx = if d.0 < 0.0 { 0.0 } else { w };
                let cy = if d.1 < 0.0 { 0.0 } else { l };
                rects
                    .iter()
                    .copied()
                    .filter(|r| {
                        let tx = if d.0 < 0.0 { r[0] <= 1e-6 } else { (r[2] - cx).abs() <= 1e-6 };
                        let ty = if d.1 < 0.0 { r[1] <= 1e-6 } else { (r[3] - cy).abs() <= 1e-6 };
                        tx && ty
                    })
                    .filter(|r| rect_area(r) >= 0.75 * main_area)
                    .max_by(|a, b| rect_area(a).total_cmp(&rect_area(b)))
                    .unwrap_or(main)
            }
        };
        let rw = (rx1 - rx0).max(0.5);
        let rl = (ry1 - ry0).max(0.5);

        let (ax, ay, s, h, seat_dist) = match anchor.wall() {
            Some(wall) => {
                let (ax, ay, depth, span) = match wall {
                    Wall::Front => (rx0 + rw * 0.5, ry0, rl, rw),
                    Wall::Back => (rx0 + rw * 0.5, ry1, rl, rw),
                    Wall::Left => (rx0, ry0 + rl * 0.5, rw, rl),
                    Wall::Right => (rx1, ry0 + rl * 0.5, rw, rl),
                };
                let s = 0.8_f64.min(depth * 0.25);
                let seat_dist = depth * 0.62;
                let h = ((seat_dist - s) * 30.0_f64.to_radians().tan()).min(span * 0.5 - 0.45).clamp(0.3, 1.5);
                (ax, ay, s, h, seat_dist)
            }
            None => {
                let ax = if d.0 < 0.0 { rx0 } else { rx1 };
                let ay = if d.1 < 0.0 { ry0 } else { ry1 };
                // Each speaker CORNER_GAP_M from its nearer wall: (s - h) / sqrt(2) = gap.
                let gap_diag = CORNER_GAP_M * SQRT_2;
                let short = rw.min(rl);
                // Keep the seat at least 0.5 m from the two far walls.
                let h_fit = ((short - 0.5) * SQRT_2 - gap_diag) / (1.0 + 3.0_f64.sqrt());
                let h = 1.0_f64.min(0.22 * short).min(h_fit).max(0.3);
                let s = h + gap_diag;
                (ax, ay, s, h, s + h * 3.0_f64.sqrt())
            }
        };
        let at = |dist: f64, side: f64, z: f64| {
            room.clamp(Point3::new(ax + n.0 * dist + lv.0 * side, ay + n.1 * dist + lv.1 * side, z), 0.1)
        };

        let mut out = self.clone();
        out.seat = at(seat_dist, 0.0, self.seat.z);
        let seat = out.seat;
        let radius = 2.0 * h;
        for sp in &mut out.speakers {
            let z = sp.pos.z;
            sp.pos = match sp.role {
                Role::Left => at(s, h, z),
                Role::Right => at(s, -h, z),
                Role::Center => at(s, 0.0, z),
                Role::SurroundLeft => around(room, seat, d, -110.0, radius, z),
                Role::SurroundRight => around(room, seat, d, 110.0, radius, z),
                Role::RearLeft => around(room, seat, d, -150.0, radius, z),
                Role::RearRight => around(room, seat, d, 150.0, radius, z),
                Role::Sub | Role::Other => sp.pos,
            };
        }
        out.clamp_into_room();
        out
    }

    /// Default spot for a newly added speaker of `role` (not on top of an existing one).
    pub fn spot_for_new(&self, role: Role) -> Point3 {
        match Frame::of(self.mirror_axis()) {
            Some(Frame::Front) => self.spot_for_new_front(role),
            Some(frame) => {
                let canon = frame.layout_to(self);
                frame.point_from(canon.spot_for_new_front(role), self.room)
            }
            None => self.spot_for_new_around(role),
        }
    }

    /// [`Layout::spot_for_new`] for a layout aimed into a corner: at the role's usual angle
    /// around the seat.
    fn spot_for_new_around(&self, role: Role) -> Point3 {
        let d = self.mirror_axis();
        let radius = find_lr(&self.speakers)
            .map(|(li, ri)| 0.5 * (self.speakers[li].pos.dist(&self.seat) + self.speakers[ri].pos.dist(&self.seat)))
            .unwrap_or(2.0)
            .max(1.0);
        let h = self.room.mean_height();
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let z_sur = 1.2_f64.min((h - 0.1).max(0.1));
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));
        let mut candidates = Vec::new();
        if let Some(mrole) = role.mirror() {
            for (idx, sp) in self.speakers.iter().enumerate() {
                if sp.role == mrole && self.mirror_of(idx).is_none() {
                    candidates.push(self.mirror_point(sp.pos));
                }
            }
        }
        let angles: &[f64] = match role {
            Role::Left => &[-30.0],
            Role::Right => &[30.0],
            Role::Center => &[0.0],
            Role::SurroundLeft => &[-110.0, -90.0],
            Role::SurroundRight => &[110.0, 90.0],
            Role::RearLeft => &[-150.0, -135.0],
            Role::RearRight => &[150.0, 135.0],
            Role::Other => &[0.0, -45.0, 45.0, -90.0, 90.0],
            Role::Sub => &[0.0, -20.0, 20.0, -45.0, 45.0, 180.0],
        };
        let z = match role {
            Role::Sub => z_sub,
            Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight => z_sur,
            _ => z_main,
        };
        for &a in angles {
            for k in [1.0, 0.75, 1.25] {
                candidates.push(around(self.room, self.seat, d, a, radius * k, z));
            }
        }
        self.pick_clear_spot(candidates, z_main)
    }

    /// The first candidate at least 0.35 m from the seat and every speaker, else the clearest.
    pub(super) fn pick_clear_spot(&self, candidates: Vec<Point3>, z_fallback: f64) -> Point3 {
        let min_clearance = |p: Point3| -> f64 {
            let seat_d = (p.x - self.seat.x).hypot(p.y - self.seat.y) - 0.1;
            self.speakers.iter().map(|s| (p.x - s.pos.x).hypot(p.y - s.pos.y)).fold(seat_d, f64::min)
        };
        let mut best_p =
            self.room.clamp(Point3::new(self.room.width * 0.5, 0.8_f64.min(self.room.length * 0.25), z_fallback), 0.1);
        let mut best_clear = f64::NEG_INFINITY;
        for raw in candidates {
            let p = self.room.clamp(raw, 0.1);
            let clear = min_clearance(p);
            if clear >= 0.35 {
                return p;
            }
            if clear > best_clear {
                best_clear = clear;
                best_p = p;
            }
        }
        best_p
    }

    /// [`Layout::spot_for_new`] for a layout facing the front wall.
    fn spot_for_new_front(&self, role: Role) -> Point3 {
        let w = self.room.width;
        let l = self.room.length;
        let h = self.room.mean_height();
        let cx = self.seat.x.clamp(0.1_f64.min(w * 0.5), (w - 0.1).max(w * 0.5));
        let y_main = 0.8_f64.min(l * 0.25);
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let y_sub = 0.35_f64.min(l * 0.15);
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));
        let z_sur = 1.2_f64.min((h - 0.1).max(0.1));

        let mut candidates = Vec::new();

        // If a solo mirror partner exists, prefer mirroring it about the seat.
        if let Some(mrole) = role.mirror() {
            for (idx, sp) in self.speakers.iter().enumerate() {
                if sp.role == mrole && self.mirror_of(idx).is_none() {
                    candidates.push(Point3::new(2.0 * self.seat.x - sp.pos.x, sp.pos.y, sp.pos.z));
                }
            }
        }

        match role {
            Role::Left => candidates.push(Point3::new(w * 0.25, y_main, z_main)),
            Role::Right => candidates.push(Point3::new(w * 0.75, y_main, z_main)),
            Role::Center => candidates.push(Point3::new(cx, 0.6_f64.min(l * 0.2), 0.9_f64.min((h - 0.1).max(0.1)))),
            Role::SurroundLeft => {
                let x = 0.35_f64.min(w * 0.15);
                let y = (self.seat.y + (self.seat.x - x).max(0.0) * 10.0_f64.to_radians().tan()).min(l - 0.2);
                candidates.push(Point3::new(x, y, z_sur));
            }
            Role::SurroundRight => {
                let x = w - 0.35_f64.min(w * 0.15);
                let y = (self.seat.y + (x - self.seat.x).max(0.0) * 10.0_f64.to_radians().tan()).min(l - 0.2);
                candidates.push(Point3::new(x, y, z_sur));
            }
            Role::RearLeft => {
                candidates.push(Point3::new((cx - w * 0.25).max(0.35), (l - 0.4).max(self.seat.y + 0.4), z_sur));
            }
            Role::RearRight => {
                candidates.push(Point3::new((cx + w * 0.25).min(w - 0.35), (l - 0.4).max(self.seat.y + 0.4), z_sur));
            }
            Role::Other => candidates.push(Point3::new(cx, y_main, z_main)),
            Role::Sub => {
                candidates.push(Point3::new((w * 0.5 - 0.5).max(0.25), y_sub, z_sub));
                candidates.push(Point3::new(w * 0.25, y_sub, z_sub));
                candidates.push(Point3::new(w * 0.75, y_sub, z_sub));
                candidates.push(Point3::new((w * 0.5 + 0.5).min(w - 0.25), y_sub, z_sub));
                candidates.push(Point3::new(w * 0.5, y_sub, z_sub));
                for k in 0..9 {
                    let frac = 0.12 + 0.76 * (k as f64 / 8.0);
                    candidates.push(Point3::new(w * frac, y_sub, z_sub));
                }
                for frac in [0.25, 0.75, 0.5] {
                    candidates.push(Point3::new(w * frac, (l - y_sub).max(y_sub), z_sub));
                }
            }
        }

        if !role.is_sub() {
            let z = if matches!(role, Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight) {
                z_sur
            } else if role == Role::Center {
                0.9_f64.min((h - 0.1).max(0.1))
            } else {
                z_main
            };
            for &y in &[y_main, (y_main + 0.45).min(l - 0.2)] {
                for k in 0..9 {
                    let frac = 0.15 + 0.70 * (k as f64 / 8.0);
                    candidates.push(Point3::new(w * frac, y, z));
                }
            }
        }

        self.pick_clear_spot(candidates, z_main)
    }

    /// Move the seat, speakers, objects and wall panels by `(dx, dy)`, m, as when the main room
    /// moves inside its bounding box (a bay added to its front or left wall). `old_room` is the
    /// room they were placed in, which says which wall line each panel is on.
    pub fn shift_contents(&mut self, old_room: RoomDims, dx: f64, dy: f64) {
        self.seat.x += dx;
        self.seat.y += dy;
        for sp in self.speakers.iter_mut().chain(self.set_aside.iter_mut().map(|s| &mut s.speaker)) {
            sp.pos.x += dx;
            sp.pos.y += dy;
        }
        for o in &mut self.objects {
            o.x += dx;
            o.y += dy;
        }
        for p in &mut self.panels {
            let (along, across) = match p.wall {
                Wall::Left | Wall::Right => (dy, dx),
                Wall::Front | Wall::Back => (dx, dy),
            };
            p.coord = Some(p.wall_coord(old_room) + across);
            p.at += along;
        }
    }

    /// Move everything inside the room (after a resize), keeping every speaker's full cabinet
    /// footprint inside the walls and reference points at least 5 cm from the walls.
    pub fn clamp_into_room(&mut self) {
        self.room = self.room.normalized();
        self.seat = self.room.clamp(self.seat, 0.05);
        let frame = self.aim_frame();
        let room = self.room;
        let seat = self.seat;
        for sp in &mut self.speakers {
            sp.pos = clamp_speaker_pos(room, seat, frame, sp, 0.0);
        }
        for o in &mut self.objects {
            *o = o.clamped(room);
        }
        self.sanitize_panel_types();
        let segs = room.wall_segments();
        self.panels.retain_mut(|p| {
            let side = match p.wall {
                Wall::Left => SlopeWall::Left,
                Wall::Right => SlopeWall::Right,
                Wall::Front => SlopeWall::Front,
                Wall::Back => SlopeWall::Back,
            };
            let target_c = p.wall_coord(room);
            let best_seg = segs.iter().filter(|s| s.side == side && s.is_axis()).min_by(|a, b| {
                let da = (a.coord() - target_c).abs() + {
                    let (lo, hi) = a.span();
                    (p.at - p.at.clamp(lo, hi)).abs()
                };
                let db = (b.coord() - target_c).abs() + {
                    let (lo, hi) = b.span();
                    (p.at - p.at.clamp(lo, hi)).abs()
                };
                da.total_cmp(&db)
            });
            let Some(seg) = best_seg else { return false };
            let (lo, hi) = seg.span();
            let seg_len = (hi - lo).max(0.0);
            let min_w = 0.1_f64.min(seg_len);
            p.width = if p.width.is_finite() { p.width.clamp(min_w, seg_len) } else { PANEL_WIDTH_M.min(seg_len) };
            let (min_at, max_at) = (lo + 0.5 * p.width, hi - 0.5 * p.width);
            p.at = if p.at.is_finite() && min_at <= max_at { p.at.clamp(min_at, max_at) } else { 0.5 * (lo + hi) };
            if seg.is_inner {
                p.coord = Some(seg.coord());
            } else {
                p.coord = None;
            }
            true
        });
    }

    /// The window added last, if any (a new window copies its size, glazing and drapes).
    fn last_window(&self) -> Option<&RoomObject> {
        self.objects.iter().rev().find(|o| o.kind == ObjectKind::Window)
    }

    /// Typical footprint of a new `kind` object in this layout (width, depth), m: a sofa turns
    /// to face the way the seat faces; a window is as wide as the last one added (laid along the
    /// back wall).
    pub fn object_size(&self, kind: ObjectKind) -> (f64, f64) {
        if let Some(last) = self.last_window().filter(|_| kind == ObjectKind::Window) {
            return (last.w.max(last.d), last.w.min(last.d));
        }
        let (w, d) = kind.default_size();
        let f = self.facing();
        if matches!(kind, ObjectKind::Sofa | ObjectKind::TvConsole | ObjectKind::Tv) && f.0.abs() > f.1.abs() + 0.2 {
            (d, w)
        } else {
            (w, d)
        }
    }

    /// A new `kind` object of its typical size placed smartly for this layout.
    pub fn new_object(&self, kind: ObjectKind) -> RoomObject {
        if kind.is_treatment() {
            let room = safe_room(self.room);
            let seat = room.clamp(self.seat, 0.05);
            let obstacles = direct_obstacles(room, &self.objects);
            let refls = compute_reflections(
                room,
                seat,
                &self.speakers,
                &self.panels,
                &self.objects,
                &self.panel_types,
                &obstacles,
                false,
            );
            let (seats, n_seats) = layout_points(room, self);
            return crate::treatment::new_treatment_object(
                room,
                kind,
                &refls,
                &self.objects,
                &self.speakers,
                &seats[..n_seats],
            );
        }
        let (cx, cy, w, d) = if matches!(kind, ObjectKind::Window | ObjectKind::Opening) {
            self.opening_spot(kind)
        } else {
            let (w, d) = self.object_size(kind);
            let (cx, cy) = self.spot_for_object(kind);
            (cx, cy, w, d)
        };
        let mut o = RoomObject::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d);
        let f = self.facing();
        match kind {
            ObjectKind::Sofa | ObjectKind::Chair => o.facing = RoomObject::facing_for_dir(f.0, f.1),
            ObjectKind::TvConsole | ObjectKind::Bookshelf => o.facing = RoomObject::facing_for_dir(-f.0, -f.1),
            ObjectKind::Tv => {
                if let Some(tc) = self.objects.iter().rev().find(|x| !x.disabled && x.kind == ObjectKind::TvConsole) {
                    o = RoomObject::tv_above_console(tc);
                } else {
                    o.facing = RoomObject::facing_for_dir(-f.0, -f.1);
                }
            }
            _ => {}
        }
        // A new window: also the top, sill, glazing and drapes of the last one added.
        if let Some(last) = self.last_window().filter(|_| kind == ObjectKind::Window) {
            o.h = last.h;
            o.window = last.window;
        }
        o.clamped(self.room)
    }

    /// Where a new window goes and the floor area it takes: `(centre x, centre y, width, depth)`,
    /// m. In a wall facing the back of the room, where no other door or window is: the back wall
    /// first, then any inner wall facing the same way (in an L or U room the back wall can be
    /// short, and the rest of it an inner wall nearer the front). When none of those is as long
    /// as the window, or they are all taken, in a left, right or front wall, turned to lie along
    /// it. When no wall is as long as the window, it is narrowed to the longest one. Never in a
    /// bay's panes, which have glass of their own, nor across a bay's opening.
    /// Place a new wall window or doorless opening flush on a free wall segment.
    pub(super) fn opening_spot(&self, kind: ObjectKind) -> (f64, f64, f64, f64) {
        let room = self.room;
        let (w, d) = self.object_size(kind);
        // Back-facing walls first, then left, right and front; of each, the outermost first.
        let order = |s: &WallSegment| match s.side {
            SlopeWall::Back => (0, -s.coord()),
            SlopeWall::Left => (1, s.coord()),
            SlopeWall::Right => (2, -s.coord()),
            SlopeWall::Front => (3, s.coord()),
        };
        let mut walls: Vec<WallSegment> = room.wall_segments().into_iter().filter(|s| s.is_axis() && !s.bay).collect();
        walls.sort_by(|a, b| {
            let (ka, kb) = (order(a), order(b));
            ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
        });
        let length = |s: &WallSegment| s.span().1 - s.span().0;
        // A window `w` wide in wall `s`, the fraction `t` of the way along the room left for it.
        let place = |s: &WallSegment, w: f64, t: f64| {
            let (a, b) = s.span();
            let along = a + 0.5 * w + t * (b - a - w);
            match s.side {
                SlopeWall::Back => (along, s.coord() - 0.5 * d, w, d),
                SlopeWall::Front => (along, s.coord() + 0.5 * d, w, d),
                SlopeWall::Left => (s.coord() + 0.5 * d, along, d, w),
                SlopeWall::Right => (s.coord() - 0.5 * d, along, d, w),
            }
        };
        let free = |&(x, y, sw, sd): &(f64, f64, f64, f64)| {
            !self.objects.iter().any(|e| {
                let (ex, ey) = e.centre();
                // Apart along the wall and across it; this window's and the other's size each way.
                let ((along, across), (mine, theirs), (my_d, their_d)) = if sw >= sd {
                    (((ex - x).abs(), (ey - y).abs()), (sw, e.w), (sd, e.d))
                } else {
                    (((ey - y).abs(), (ex - x).abs()), (sd, e.d), (sw, e.w))
                };
                // A door counts where its floor area reaches this wall.
                let reach = if e.kind == ObjectKind::Door { 0.5 * (my_d + their_d) } else { 0.5 };
                e.kind.is_opening() && along < 0.5 * (mine + theirs) && across < reach
            })
        };
        let spots: Vec<(f64, f64, f64, f64)> = walls
            .iter()
            .filter(|s| length(s) >= w)
            .flat_map(|s| [0.5, 0.25, 0.75, 0.1, 0.9].map(|t| place(s, w, t)))
            .collect();
        if let Some(spot) = spots.iter().find(|p| free(p)).or(spots.first()) {
            return *spot;
        }
        // No wall is as long as the window: the longest one (of equals, the first in the order
        // above), and the window as wide as that wall.
        match walls.iter().rev().max_by(|a, b| length(a).total_cmp(&length(b))) {
            Some(s) => place(s, length(s).min(w), 0.5),
            None => (0.5 * room.width, room.length - 0.5 * d, w, d),
        }
    }

    /// Put what no map of `kind` reads back to its default ([`heatmap`], [`side_heatmap_at`],
    /// [`wave_volume`]): frequency and standing-wave maps do not read the floor covering; clarity,
    /// seat, and speaker maps do (via early-reflection scoring). Two layouts that are equal after
    /// this have the same map.
    pub fn keep_map_inputs(&mut self, kind: MapKind) {
        if matches!(kind, MapKind::Frequency { .. }) {
            self.floor_covering = crate::floor_covering::FloorCovering::Hard;
        }
    }

    /// Whether a map of `kind` is the same for `other` as for this layout: they are equal in
    /// everything such a map reads ([`Self::keep_map_inputs`]).
    pub fn same_map_as(&self, other: &Layout, kind: MapKind) -> bool {
        if self == other {
            return true;
        }
        let covering = matches!(kind, MapKind::Frequency { .. }) && self.floor_covering != other.floor_covering;
        if !covering {
            return false;
        }
        let (mut a, mut b) = (self.clone(), other.clone());
        a.keep_map_inputs(kind);
        b.keep_map_inputs(kind);
        a == b
    }
}
