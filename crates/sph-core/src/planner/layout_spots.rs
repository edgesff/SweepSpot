//! Finding clear wall/corner placement spots for newly added room objects.

use super::*;

impl Layout {
    /// Where a new `kind` object of its typical size fits: against a wall or in a corner, clear of
    /// the seat, the speakers and the other objects if possible (doors go in a corner of the back
    /// wall, rugs under the seat area, windows where [`Self::window_spot`] says). Returns its
    /// centre.
    pub fn spot_for_object(&self, kind: ObjectKind) -> (f64, f64) {
        let room = self.room;
        if matches!(kind, ObjectKind::Window | ObjectKind::Opening) {
            let (cx, cy, ..) = self.opening_spot(kind);
            return (cx, cy);
        }
        let (w, d) = self.object_size(kind);
        let (w, d) = (w.min(room.width), d.min(room.length));
        if kind == ObjectKind::Sofa {
            // Under the seat, its back a little behind the listener's head.
            let f = self.facing();
            let (cx, cy) = (self.seat.x - f.0 * 0.15, self.seat.y - f.1 * 0.15);
            return RoomObject::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d).clamped(room).centre();
        }
        if kind == ObjectKind::Rug {
            // In front of the seat, between it and the speakers.
            let f = self.facing();
            let (cx, cy) = (self.seat.x + f.0 * 0.9, self.seat.y + f.1 * 0.9);
            let c = RoomObject::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d).clamped(room).centre();
            return c;
        }
        let (hw, hd) = (0.5 * w, 0.5 * d);
        let mut spots = Vec::new();
        if matches!(kind, ObjectKind::TvConsole | ObjectKind::Tv) {
            let f = self.facing();
            let front = if f.0.abs() > f.1.abs() + 0.2 {
                (if f.0 > 0.0 { room.width - hw } else { hw }, 0.5 * room.length)
            } else {
                (0.5 * room.width, if f.1 > 0.0 { room.length - hd } else { hd })
            };
            spots.push(front);
        }
        spots.extend([
            (hw, room.length - hd),
            (room.width - hw, room.length - hd),
            (0.5 * room.width, room.length - hd),
            (hw, 0.5 * room.length),
            (room.width - hw, 0.5 * room.length),
            (hw, hd),
            (room.width - hw, hd),
        ]);
        if kind == ObjectKind::Door {
            spots.truncate(2);
            spots.extend([(hw, hd), (room.width - hw, hd)]);
            // Not where a window is, if another corner is clear of them: a doorway cannot be
            // where the glass is.
            let on_a_window = |&(cx, cy): &(f64, f64)| {
                self.objects
                    .iter()
                    .filter(|o| matches!(o.kind, ObjectKind::Window | ObjectKind::Opening) && !o.disabled)
                    .any(|o| {
                        let (ox, oy) = o.centre();
                        (cx - ox).abs() < 0.5 * (w + o.w) && (cy - oy).abs() < 0.5 * (d + o.d)
                    })
            };
            if !spots.iter().all(on_a_window) {
                spots.retain(|p| !on_a_window(p));
            }
        } else {
            // Then anywhere along the side and back walls.
            for k in 1..8 {
                let t = k as f64 / 8.0;
                let y = hd + t * (room.length - d);
                let x = hw + t * (room.width - w);
                spots.extend([(hw, y), (room.width - hw, y), (x, room.length - hd)]);
            }
        }
        let (seats, n_seats) = layout_points(room, self);
        // The floor each blocking object takes up, worked out once for all the spots.
        let taken: Vec<RoomObject> =
            self.objects.iter().filter(|o| o.blocks_speakers()).map(|o| crate::mounting::occupied(room, o)).collect();
        let clearance = |cx: f64, cy: f64| -> f64 {
            let o = RoomObject::sized(kind, cx - hw, cy - hd, w, d);
            let mut m = seats[..n_seats].iter().fold(f64::INFINITY, |m, p| m.min(o.gap(p.x, p.y) - 0.4));
            for sp in &self.speakers {
                m = m.min(o.gap(sp.pos.x, sp.pos.y) - 0.3);
            }
            for other in &taken {
                let (ox, oy) = other.centre();
                let sep_x = (cx - ox).abs() - 0.5 * (w + other.w);
                let sep_y = (cy - oy).abs() - 0.5 * (d + other.d);
                m = m.min(sep_x.max(sep_y));
            }
            m
        };
        if !room.is_rectangular() {
            for spot in &mut spots {
                *spot = RoomObject::sized(kind, spot.0 - hw, spot.1 - hd, w, d).clamped(room).centre();
            }
        }
        spots.iter().copied().find(|&(x, y)| clearance(x, y) >= 0.0).unwrap_or_else(|| {
            spots.iter().copied().max_by(|a, b| clearance(a.0, a.1).total_cmp(&clearance(b.0, b.1))).unwrap()
        })
    }
}
