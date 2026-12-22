//! The settings of Auto-place: the numbers of [`SpacingRules`] and [`RoomRules`] as the pop-up
//! beside its button shows and takes them.

use super::{item_ops, schedule_save, Controller};
use crate::{AppWindow, Planner};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use sph_core::planner::{RoomRules, SpacingRules};
use sph_core::units;
use std::cell::RefCell;
use std::rc::Rc;

/// How a number is shown, with the least and the most it can be.
#[derive(Clone, Copy)]
enum Kind {
    Percent(f64, f64),
    /// Metres.
    Length(f64, f64),
}

struct Rule {
    kind: Kind,
    get: fn(&SpacingRules, &RoomRules) -> f64,
    set: fn(&mut SpacingRules, &mut RoomRules, f64),
}

/// In the order of the fields of the pop-up (`index` in `planner_auto_rules.slint`).
const RULES: [Rule; 11] = [
    Rule { kind: Kind::Percent(0.0, 1.0), get: |s, _| s.fill, set: |s, _, v| s.fill = v },
    Rule { kind: Kind::Length(0.6, 15.0), get: |s, _| s.most_apart, set: |s, _, v| s.most_apart = v },
    Rule { kind: Kind::Percent(0.2, 1.5), get: |s, _| s.least_ratio, set: |s, _, v| s.least_ratio = v },
    Rule { kind: Kind::Percent(0.2, 1.5), get: |s, _| s.most_ratio, set: |s, _, v| s.most_ratio = v },
    Rule { kind: Kind::Percent(0.0, 0.45), get: |s, _| s.side_share, set: |s, _, v| s.side_share = v },
    Rule { kind: Kind::Length(0.0, 5.0), get: |s, _| s.side_most, set: |s, _, v| s.side_most = v },
    Rule { kind: Kind::Percent(0.05, 1.0), get: |_, r| r.front_share, set: |_, r, v| r.front_share = v },
    Rule { kind: Kind::Length(0.0, 15.0), get: |_, r| r.uneven, set: |_, r, v| r.uneven = v },
    Rule { kind: Kind::Length(0.0, 5.0), get: |_, r| r.off_sofa, set: |_, r, v| r.off_sofa = v },
    Rule { kind: Kind::Length(0.0, 5.0), get: |_, r| r.off_wall, set: |_, r, v| r.off_wall = v },
    Rule { kind: Kind::Length(0.0, 3.0), get: |_, r| r.walkway, set: |_, r, v| r.walkway = v },
];

impl Kind {
    fn text(self, v: f64) -> String {
        match self {
            Kind::Percent(..) => format!("{:.0}", 100.0 * v),
            Kind::Length(..) => units::field(v),
        }
    }

    fn holds(self, v: f64) -> bool {
        let (Kind::Percent(least, most) | Kind::Length(least, most)) = self;
        v.is_finite() && (least - 1e-9..=most + 1e-9).contains(&v)
    }

    /// The number typed as `text` over `now`; `now` itself for the text it is shown as.
    fn parse(self, text: &str, now: f64) -> Result<f64, String> {
        let text = text.trim();
        if text == self.text(now) {
            return Ok(now);
        }
        let v = match self {
            Kind::Percent(..) => units::eval_number(text.trim_end_matches('%').trim()).map(|v| v / 100.0),
            Kind::Length(..) => units::parse_field(text, now),
        };
        let (Kind::Percent(least, most) | Kind::Length(least, most)) = self;
        // The limits as they are shown, rounded, are within them.
        let near = |v: f64| if (least - 0.007..=most + 0.007).contains(&v) { v.clamp(least, most) } else { v };
        let v = if matches!(self, Kind::Length(..)) { v.map(near) } else { v };
        v.filter(|v| self.holds(*v)).ok_or_else(|| {
            let unit = if matches!(self, Kind::Percent(..)) { " %" } else { "" };
            format!("Enter {} to {}{unit}.", self.text(least), self.text(most))
        })
    }
}

fn texts(rules: &SpacingRules) -> Vec<SharedString> {
    let room = rules.room.unwrap_or_default();
    RULES.iter().map(|r| r.kind.text((r.get)(rules, &room)).into()).collect()
}

/// `rules` with number `index` typed as `text`.
fn entered(rules: &SpacingRules, index: usize, text: &str) -> Result<SpacingRules, String> {
    let Some(rule) = RULES.get(index) else { return Ok(*rules) };
    let mut next = *rules;
    let mut room = rules.room.unwrap_or_default();
    let v = rule.kind.parse(text, (rule.get)(rules, &room))?;
    (rule.set)(&mut next, &mut room, v);
    next.room = Some(room);
    if next.least_ratio > next.most_ratio {
        return Err("AT LEAST cannot be more than AT MOST.".into());
    }
    Ok(next)
}

/// Rules read from a file, with the usual number for each that makes no sense.
pub(super) fn sanitized(rules: SpacingRules) -> SpacingRules {
    let usual = SpacingRules::default();
    let (usual_room, mut room) = (usual.room.unwrap_or_default(), rules.room.unwrap_or_default());
    let mut out = rules;
    for rule in &RULES {
        if !rule.kind.holds((rule.get)(&out, &room)) {
            (rule.set)(&mut out, &mut room, (rule.get)(&usual, &usual_room));
        }
    }
    if out.least_ratio > out.most_ratio {
        (out.least_ratio, out.most_ratio) = (usual.least_ratio, usual.most_ratio);
    }
    SpacingRules { room: Some(room), ..out }
}

/// Show the settings in the units of now, with `note` about the last one typed.
pub(super) fn show(ctrl: &Rc<RefCell<Controller>>, note: &str) {
    let (ui, rules) = {
        let c = ctrl.borrow();
        (c.ui.upgrade(), c.auto_rules)
    };
    let Some(ui) = ui else { return };
    let p = ui.global::<Planner>();
    p.set_auto_rules(ModelRc::new(VecModel::from(texts(&rules))));
    p.set_auto_rules_changed(rules != SpacingRules::default());
    p.set_auto_rules_note(note.into());
}

pub(super) fn connect(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    let weak = Rc::downgrade(ctrl);
    p.on_open_auto_rules(move || {
        let Some(ctrl) = weak.upgrade() else { return };
        show(&ctrl, "");
        let ui = ctrl.borrow().ui.upgrade();
        if let Some(ui) = ui {
            ui.global::<Planner>().set_auto_rules_open(true);
        }
    });

    let weak = Rc::downgrade(ctrl);
    p.on_auto_rule_entered(move |index, text| {
        let Some(ctrl) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let now = ctrl.borrow().auto_rules;
        match entered(&now, index, &text) {
            Ok(next) => change(&ctrl, next),
            Err(note) => show(&ctrl, &note),
        }
    });

    let weak = Rc::downgrade(ctrl);
    p.on_auto_rules_reset(move || {
        let Some(ctrl) = weak.upgrade() else { return };
        change(&ctrl, SpacingRules::default());
    });
}

/// Take `rules`, show them, and save them if they are other ones.
fn change(ctrl: &Rc<RefCell<Controller>>, rules: SpacingRules) {
    let changed = {
        let mut c = ctrl.borrow_mut();
        std::mem::replace(&mut c.auto_rules, rules) != rules
    };
    show(ctrl, "");
    if changed {
        // A search that is running keeps to the numbers as they were.
        item_ops::cancel_auto_place(ctrl);
        schedule_save(ctrl);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner_view::test_units::{imperial, metric};

    #[test]
    fn every_number_is_shown_and_taken_back_as_it_was() {
        let _units = metric();
        let usual = SpacingRules::default();
        let shown = ["90", "400", "83", "100", "20", "61", "33", "30", "46", "61", "91"];
        assert_eq!(texts(&usual), shown);
        // A field left as it is changes nothing, although it shows a rounded number.
        for (i, text) in shown.iter().enumerate() {
            assert_eq!(entered(&usual, i, text), Ok(usual), "{i}");
        }
        for (i, text) in ["95", "350", "70", "110", "15 %", "0.5m", "25", "10", "60", "80", "0"].iter().enumerate() {
            let next = entered(&usual, i, text).unwrap();
            assert_ne!(next, usual, "{i}");
            let changed = texts(&next).iter().zip(texts(&usual)).filter(|(a, b)| **a != *b).count();
            assert_eq!(changed, 1, "{i}");
            assert_eq!(sanitized(next), next, "{i}");
        }
    }

    #[test]
    fn lengths_can_be_typed_in_feet_and_inches() {
        let _units = imperial();
        let usual = SpacingRules::default();
        assert_eq!(texts(&usual)[1], "13′ 1.5″");
        assert_eq!(texts(&usual)[8], "1′ 6″");
        let next = entered(&usual, 5, "2' 6\"").unwrap();
        assert!((next.side_most - 0.762).abs() < 1e-9);
        assert_eq!(entered(&usual, 1, "60"), Err("Enter 1′ 11.5″ to 49′ 2.5″.".to_string()));
        for (i, text, v) in [(1, "1' 11.5\"", 0.6), (1, "49' 2.5\"", 15.0), (5, "16' 5\"", 5.0)] {
            let next = entered(&usual, i, text).unwrap();
            assert!(((RULES[i].get)(&next, &RoomRules::default()) - v).abs() < 0.007, "{text}");
        }
    }

    #[test]
    fn what_makes_no_sense_is_not_taken() {
        let _units = metric();
        let usual = SpacingRules::default();
        for (i, text) in [(0, "120"), (0, "wide"), (1, "10"), (4, "-5"), (6, ""), (10, "400")] {
            assert!(entered(&usual, i, text).is_err(), "{i}: {text}");
        }
        assert_eq!(entered(&usual, 0, "120"), Err("Enter 0 to 100 %.".to_string()));
        assert!(entered(&usual, 2, "110").is_err());
        let odd = SpacingRules {
            fill: f64::NAN,
            most_apart: -3.0,
            least_ratio: 1.2,
            most_ratio: 0.9,
            room: None,
            side_share: 0.3,
            ..usual
        };
        assert_eq!(sanitized(odd), SpacingRules { side_share: 0.3, ..usual });
    }
}
