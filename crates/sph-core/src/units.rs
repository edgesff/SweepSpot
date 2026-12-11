//! Length units for display and input: metric (metres / centimetres) or imperial (feet and
//! inches). Everything is stored and computed in metres; this only changes how lengths are
//! written and read, so switching back and forth never loses or rounds a stored value.

use std::sync::atomic::{AtomicBool, Ordering};

const M_PER_IN: f64 = 0.0254;
const IN_PER_FT: f64 = 12.0;

static IMPERIAL: AtomicBool = AtomicBool::new(false);

/// Use feet and inches (`true`) or metres (`false`) for every length the app writes.
pub fn set_imperial(on: bool) {
    IMPERIAL.store(on, Ordering::Relaxed);
}

pub fn imperial() -> bool {
    IMPERIAL.load(Ordering::Relaxed)
}

/// A length for labels and text: "2.35 m" or "7′ 9″".
pub fn len(m: f64) -> String {
    len_in(m, imperial())
}

fn len_in(m: f64, imperial: bool) -> String {
    if imperial {
        ft_in(m)
    } else {
        format!("{m:.2} m")
    }
}

/// A short length, such as a difference or a gap: "12 cm" or "4.7″".
pub fn short(m: f64) -> String {
    short_in(m, imperial())
}

fn short_in(m: f64, imperial: bool) -> String {
    if imperial {
        let inches = m / M_PER_IN;
        if inches.abs() < 10.0 {
            format!("{inches:.1}″")
        } else {
            format!("{inches:.0}″")
        }
    } else {
        format!("{:.0} cm", m * 100.0)
    }
}

/// Feet and whole inches, e.g. 2.35 → "7′ 9″" (or "9″" under a foot).
pub fn ft_in(m: f64) -> String {
    let neg = m < 0.0;
    let total_in = (m.abs() / M_PER_IN).round() as i64;
    let (ft, inch) = (total_in / 12, total_in % 12);
    let sign = if neg && total_in > 0 { "−" } else { "" };
    if ft == 0 {
        format!("{sign}{inch}″")
    } else {
        format!("{sign}{ft}′ {inch}″")
    }
}

/// A length for an edit field (no unit word in metric, it sits next to the field): "2.35" or
/// "7′ 8.5″" (half-inch steps, so typing back what is shown changes the value by < 7 mm).
pub fn field(m: f64) -> String {
    field_in(m, imperial())
}

fn field_in(m: f64, imperial: bool) -> String {
    if imperial {
        let half_in = (m.max(0.0) / M_PER_IN * 2.0).round() as i64;
        let ft = half_in / 24;
        let rem = (half_in % 24) as f64 / 2.0;
        if rem.fract() == 0.0 {
            format!("{ft}′ {rem:.0}″")
        } else {
            format!("{ft}′ {rem:.1}″")
        }
    } else {
        format!("{m:.2}")
    }
}

/// Unit word shown next to an edit field: "m" or "ft".
pub fn field_unit() -> &'static str {
    if imperial() {
        "ft"
    } else {
        "m"
    }
}

/// Parse what was typed in a length field, in the current units, to metres.
///
/// Metric: "2.35", "2,35", "2.35 m", "235 cm", "2350 mm". Imperial: "7′ 8.5″", "7' 8.5\"",
/// "7 ft 8 in", "7 8" (feet then inches), "7.5" or "7.5 ft" (decimal feet), "92 in" / "92″".
/// A number with an explicit unit is read in that unit whatever the current units are.
pub fn parse(text: &str) -> Option<f64> {
    parse_in(text, imperial())
}

fn parse_in(text: &str, imperial: bool) -> Option<f64> {
    let t = text.trim().replace(',', ".").to_lowercase();
    let t = t.replace(['′', '’'], "'").replace(['″', '”', '“'], "\"");
    let t = t.replace("''", "\"");
    if t.is_empty() {
        return None;
    }

    // Split into numbers and the unit words that follow them.
    let mut parts: Vec<(f64, String)> = Vec::new();
    let mut chars = t.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() || c == '.' || c == '-' {
            let mut num = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() || d == '.' || (d == '-' && num.is_empty()) {
                    num.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            let mut unit = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_alphabetic() || d == '\'' || d == '"' {
                    unit.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push((num.parse::<f64>().ok()?, unit));
        } else if c.is_whitespace() {
            chars.next();
        } else {
            return None;
        }
    }
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }

    let to_m = |v: f64, unit: &str, default_imperial_unit: &str| -> Option<f64> {
        let u = if unit.is_empty() { default_imperial_unit } else { unit };
        let factor = match u {
            "m" | "meter" | "meters" | "metre" | "metres" => 1.0,
            "cm" => 0.01,
            "mm" => 0.001,
            "'" | "ft" | "foot" | "feet" => IN_PER_FT * M_PER_IN,
            "\"" | "in" | "inch" | "inches" => M_PER_IN,
            _ => return None,
        };
        Some(v * factor)
    };

    let m = match parts.as_slice() {
        [(v, u)] => {
            if u.is_empty() && !imperial {
                *v
            } else {
                to_m(*v, u, "ft")?
            }
        }
        // Two numbers: feet then inches ("7' 8\"", "7 ft 8", "7 8").
        [(a, ua), (b, ub)] => {
            let a_m = to_m(*a, ua, "ft")?;
            let b_m = to_m(*b, ub, "in")?;
            if !matches!(ua.as_str(), "" | "'" | "ft" | "foot" | "feet") {
                return None;
            }
            if !matches!(ub.as_str(), "" | "\"" | "in" | "inch" | "inches") {
                return None;
            }
            a_m + b_m
        }
        _ => return None,
    };
    m.is_finite().then_some(m)
}

/// `text` as typed in a field that was showing `current` (metres): `current` itself when the
/// text is still exactly what the field showed (so an untouched, rounded field never moves
/// anything), else the parsed value.
pub fn parse_field(text: &str, current: f64) -> Option<f64> {
    parse_field_in(text, current, imperial())
}

fn parse_field_in(text: &str, current: f64, imperial: bool) -> Option<f64> {
    if text.trim() == field_in(current, imperial) {
        Some(current)
    } else {
        parse_in(text, imperial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_metric() {
        let m = false;
        assert_eq!(len_in(2.345, m), "2.35 m");
        assert_eq!(short_in(0.123, m), "12 cm");
        assert_eq!(field_in(4.5, m), "4.50");
        assert_eq!(parse_in("4.5", m), Some(4.5));
        assert_eq!(parse_in("4,5 m", m), Some(4.5));
        assert!((parse_in("235 cm", m).unwrap() - 2.35).abs() < 1e-12);
        assert!((parse_in("8 ft", m).unwrap() - 2.4384).abs() < 1e-9);
        assert_eq!(parse_in("abc", m), None);
        assert_eq!(parse_field_in("4.50", 4.4987, m), Some(4.4987));
    }

    #[test]
    fn formats_and_parses_imperial() {
        let i = true;
        assert_eq!(len_in(2.35, i), "7′ 9″");
        assert_eq!(len_in(0.2, i), "8″");
        assert_eq!(field_in(2.35, i), "7′ 8.5″");
        assert_eq!(field_in(0.3048, i), "1′ 0″");
        for s in ["7' 8.5\"", "7′ 8.5″", "7 ft 8.5 in", "7 8.5", "92.5 in", "92.5\""] {
            assert!((parse_in(s, i).unwrap() - 92.5 * 0.0254).abs() < 1e-9, "{s}");
        }
        assert!((parse_in("7.5", i).unwrap() - 7.5 * 0.3048).abs() < 1e-9);
        assert!((parse_in("2.3 m", i).unwrap() - 2.3).abs() < 1e-12);
        // An untouched field gives the exact stored value back, not the rounded one.
        assert_eq!(parse_field_in(&field_in(2.3456, i), 2.3456, i), Some(2.3456));
        assert_eq!(short_in(0.05, i), "2.0″");
    }
}
