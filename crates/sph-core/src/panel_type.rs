//! Named panel types: absorption coefficients typed in from a test report, and scattering
//! coefficients for a diffuser, shared by any number of treatment objects
//! ([`RoomObject::panel_type`]).
//!
//! The values describe the panel mounted flush on its backing surface. A treatment object with a
//! type takes its absorption from the type instead of the built-in table of its kind, and its
//! scattering in every band the type has a value for; its size and thickness stay geometry only.
//! As for a built-in panel, the values count on every exposed face of the piece, edges included.

use crate::acoustics::{Bands, BANDS_HZ, NB};
use crate::planner::{Layout, RoomObject};
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

/// Number of frequencies a panel type can have a value at.
pub const PANEL_TYPE_POINTS: usize = 21;
/// The third-octave centre frequencies a panel type can have a value at, Hz.
pub const PANEL_TYPE_HZ: [f64; PANEL_TYPE_POINTS] = [
    50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0,
    2000.0, 2500.0, 3150.0, 4000.0, 5000.0,
];
/// Positions in [`PANEL_TYPE_HZ`] of the octave centres 125 Hz to 4 kHz
/// ([`crate::acoustics::BANDS_HZ`]): a type needs a value at each of them.
pub const PANEL_TYPE_OCTAVE_POINTS: [usize; NB] = [4, 7, 10, 13, 16, 19];
/// Lowest and highest absorption coefficient a type accepts (test reports give values above 1).
pub const PANEL_TYPE_ALPHA_RANGE: (f64, f64) = (0.0, 1.5);
/// The most absorption counted in a calculation, as for the built-in materials.
pub const PANEL_TYPE_ALPHA_LIMIT: f64 = 0.99;
/// Scattering of a pattern far smaller and far larger than the wavelength
/// ([`PanelType::scattering_of_pattern`]).
const PATTERN_SCATTERING: (f64, f64) = (0.10, 0.55);
/// Smallest and largest pattern width the scattering can be estimated from, m.
pub const PANEL_TYPE_PATTERN_RANGE_M: (f64, f64) = (0.01, 2.0);
/// Mean scattering from 500 Hz to 4 kHz from which a panel type counts as a diffuser, and the
/// scattering from which it works in a band. Our choice: the literature has no such limit, but
/// smooth walls (about 0.02 to 0.1, Cox and D'Antonio,
/// *Acoustic Absorbers and Diffusers*, 2nd ed., 2009, p. 415) lie well below it and purpose-made diffusers above it. It only
/// decides about the note on the distance to the seat.
const DIFFUSER_SCATTERING: f64 = 0.30;
/// Highest id a type can have.
pub const PANEL_TYPE_MAX_ID: u32 = i32::MAX as u32;
/// First entry of the Panel type chooser: the absorption of the piece's kind, no panel type. A
/// type cannot have it as its name (in any letter case).
pub const PANEL_TYPE_BUILT_IN: &str = "Built-in";
/// Last entry of the Panel type chooser while the layout has no unmodified ready-made diffuser.
/// Reserved so a user type cannot collide with that action row.
pub const PANEL_TYPE_ADD_BASIC: &str = "+ Basic diffuser";
/// Name of the ready-made diffuser ([`Layout::add_basic_diffuser`]).
pub const BASIC_DIFFUSER: &str = "Basic diffuser";

fn is_reserved_panel_type_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(PANEL_TYPE_BUILT_IN) || name.eq_ignore_ascii_case(PANEL_TYPE_ADD_BASIC)
}
/// Octave-band absorption and scattering of the ready-made diffuser: our round figures, no
/// measurement, close to the maker's test values of a commercial diffuser 23 cm deep with wells
/// (absorption within 0.03, scattering within 0.07). Cox and D'Antonio (*Acoustic Absorbers and
/// Diffusers*, 2nd ed., 2009, p. 233) give 0.24 as the mean absorption of one 20 cm deep, with
/// the most at 500 Hz. Published absorption differs widely, from about 0.05 to 1 (pp. 233 and
/// 320), the highest partly from poor construction.
const BASIC_DIFFUSER_BANDS: (Bands, Bands) =
    ([0.20, 0.25, 0.30, 0.20, 0.20, 0.20], [0.10, 0.20, 0.40, 0.70, 0.75, 0.70]);

/// A named set of absorption coefficients, and scattering coefficients if it has any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedPanelType", into = "SavedPanelType")]
pub struct PanelType {
    /// What objects refer to it by ([`RoomObject::panel_type`]): unique in a layout, from 1 to
    /// [`PANEL_TYPE_MAX_ID`], and kept when the type is renamed or edited.
    pub id: u32,
    pub name: String,
    /// Absorption coefficient at each of [`PANEL_TYPE_HZ`] as typed, `None` where left blank.
    pub alpha: [Option<f64>; PANEL_TYPE_POINTS],
    /// Scattering coefficient (ISO 17497-1) per octave band ([`BANDS_HZ`]) as typed, in the range
    /// of an absorption coefficient ([`PANEL_TYPE_ALPHA_RANGE`]). `None` where left blank: the
    /// band keeps the built-in scattering of the object's kind.
    pub scattering: [Option<f64>; NB],
}

/// A [`PanelType`] as saved: only the values entered, each with its frequency.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedPanelType {
    /// Anything in a file that is not a whole number from 1 to [`PANEL_TYPE_MAX_ID`] is read as
    /// 0, which no type can have.
    #[serde(deserialize_with = "saved_id")]
    id: u32,
    /// Anything in a file that is not text is read as no name.
    #[serde(deserialize_with = "saved_name")]
    name: String,
    /// `[Hz, absorption coefficient]`. An entry in a file that is not two numbers is skipped.
    #[serde(deserialize_with = "saved_points")]
    points: Vec<[f64; 2]>,
    /// `[Hz, scattering coefficient]`, read as `points` are; not written if there are none.
    #[serde(deserialize_with = "saved_points", skip_serializing_if = "Vec::is_empty")]
    scattering: Vec<[f64; 2]>,
}

/// A value of any shape read from a file, kept only as far as a panel type's id, name or points
/// need it: a wrongly typed value there must not make the whole file unreadable.
enum Loose {
    Number(f64),
    Text(String),
    List(Vec<Loose>),
    Other,
}

impl Loose {
    /// The value as a panel type id: a whole number from 1 to [`PANEL_TYPE_MAX_ID`].
    fn id(&self) -> Option<u32> {
        match *self {
            Loose::Number(n) if n.fract() == 0.0 && (1.0..=f64::from(PANEL_TYPE_MAX_ID)).contains(&n) => Some(n as u32),
            _ => None,
        }
    }

    /// The value as a point: a list of exactly two finite numbers.
    fn point(&self) -> Option<[f64; 2]> {
        match self {
            Loose::List(v) => match v[..] {
                [Loose::Number(hz), Loose::Number(a)] if hz.is_finite() && a.is_finite() => Some([hz, a]),
                _ => None,
            },
            _ => None,
        }
    }

    /// The value as a list of points, without the entries that are not one.
    fn points(&self) -> Vec<[f64; 2]> {
        match self {
            Loose::List(v) => v.iter().filter_map(Loose::point).collect(),
            _ => Vec::new(),
        }
    }
}

impl<'de> Deserialize<'de> for Loose {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LooseVisitor;

        impl<'de> Visitor<'de> for LooseVisitor {
            type Value = Loose;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_u64<E>(self, n: u64) -> Result<Loose, E> {
                Ok(Loose::Number(n as f64))
            }
            fn visit_i64<E>(self, n: i64) -> Result<Loose, E> {
                Ok(Loose::Number(n as f64))
            }
            fn visit_f64<E>(self, n: f64) -> Result<Loose, E> {
                Ok(Loose::Number(n))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Loose, E> {
                Ok(Loose::Other)
            }
            fn visit_str<E>(self, s: &str) -> Result<Loose, E> {
                Ok(Loose::Text(s.to_string()))
            }
            fn visit_unit<E>(self) -> Result<Loose, E> {
                Ok(Loose::Other)
            }
            fn visit_none<E>(self) -> Result<Loose, E> {
                Ok(Loose::Other)
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Loose, D::Error> {
                Loose::deserialize(d)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Loose, A::Error> {
                let mut list = Vec::new();
                while let Some(v) = seq.next_element()? {
                    list.push(v);
                }
                Ok(Loose::List(list))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Loose, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Loose::Other)
            }
        }

        d.deserialize_any(LooseVisitor)
    }
}

/// [`SavedPanelType::id`] from a file.
fn saved_id<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(Loose::deserialize(d)?.id().unwrap_or(0))
}

/// [`SavedPanelType::name`] from a file.
fn saved_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Loose::deserialize(d)? {
        Loose::Text(name) => name,
        _ => String::new(),
    })
}

/// [`SavedPanelType::points`] or [`SavedPanelType::scattering`] from a file.
fn saved_points<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<[f64; 2]>, D::Error> {
    Ok(Loose::deserialize(d)?.points())
}

/// [`RoomObject::panel_type`] from a file: anything that is not a whole number from 1 to
/// [`PANEL_TYPE_MAX_ID`] is read as no type.
pub(crate) fn saved_reference<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(Loose::deserialize(d)?.id())
}

/// An entry of the list of panel types in a file: a panel type if it is written as an object,
/// nothing for anything else.
struct SavedEntry(Option<PanelType>);

impl<'de> Deserialize<'de> for SavedEntry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct EntryVisitor;

        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = SavedEntry;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_u64<E>(self, _: u64) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_bool<E>(self, _: bool) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_unit<E>(self) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_none<E>(self) -> Result<SavedEntry, E> {
                Ok(SavedEntry(None))
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<SavedEntry, D::Error> {
                SavedEntry::deserialize(d)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<SavedEntry, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(SavedEntry(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SavedEntry, A::Error> {
                let mut saved = SavedPanelType::default();
                let (mut seen_id, mut seen_name, mut seen_points, mut seen_scattering) = (false, false, false, false);
                let mut dup = false;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "id" if !seen_id => {
                            seen_id = true;
                            saved.id = map.next_value::<Loose>()?.id().unwrap_or(0);
                        }
                        "name" if !seen_name => {
                            seen_name = true;
                            saved.name = match map.next_value::<Loose>()? {
                                Loose::Text(s) => s,
                                _ => String::new(),
                            };
                        }
                        "points" if !seen_points => {
                            seen_points = true;
                            saved.points = map.next_value::<Loose>()?.points();
                        }
                        "scattering" if !seen_scattering => {
                            seen_scattering = true;
                            saved.scattering = map.next_value::<Loose>()?.points();
                        }
                        "id" | "name" | "points" | "scattering" => {
                            dup = true;
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(SavedEntry((!dup).then(|| saved.into())))
            }
        }

        d.deserialize_any(EntryVisitor)
    }
}

/// [`Layout::panel_types`] from a file: the entries of a list that are written as objects.
/// Anything else than a list is read as no panel types.
pub(crate) fn saved_types<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PanelType>, D::Error> {
    struct ListVisitor;
    impl<'de> Visitor<'de> for ListVisitor {
        type Value = Vec<PanelType>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of panel types")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<PanelType>, A::Error> {
            let mut out = Vec::new();
            while let Some(SavedEntry(entry)) = seq.next_element::<SavedEntry>()? {
                if let Some(t) = entry {
                    out.push(t);
                }
            }
            Ok(out)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E>(self, _: u64) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_bool<E>(self, _: bool) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_str<E>(self, _: &str) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E>(self) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_none<E>(self) -> Result<Vec<PanelType>, E> {
            Ok(Vec::new())
        }
        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Vec<PanelType>, D::Error> {
            d.deserialize_any(self)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<PanelType>, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
    }
    d.deserialize_any(ListVisitor)
}

impl From<PanelType> for SavedPanelType {
    fn from(t: PanelType) -> Self {
        let points = PANEL_TYPE_HZ.iter().zip(t.alpha).filter_map(|(&hz, a)| a.map(|a| [hz, a])).collect();
        let scattering = BANDS_HZ.iter().zip(t.scattering).filter_map(|(&hz, s)| s.map(|s| [hz, s])).collect();
        Self { id: t.id, name: t.name, points, scattering }
    }
}

impl From<SavedPanelType> for PanelType {
    /// Values at a frequency that is not one of [`PANEL_TYPE_HZ`] are dropped; values out of
    /// range are brought into it.
    fn from(s: SavedPanelType) -> Self {
        fn at_centres<const N: usize>(points: &[[f64; 2]], centres: &[f64; N]) -> [Option<f64>; N] {
            let mut out = [None; N];
            for &[hz, v] in points {
                let at = centres.iter().position(|&c| hz > 0.0 && (hz / c).ln().abs() < 0.06);
                if let (Some(i), true) = (at, v.is_finite()) {
                    out[i] = Some(v.clamp(PANEL_TYPE_ALPHA_RANGE.0, PANEL_TYPE_ALPHA_RANGE.1));
                }
            }
            out
        }
        Self {
            id: s.id,
            name: s.name,
            alpha: at_centres(&s.points, &PANEL_TYPE_HZ),
            scattering: at_centres(&s.scattering, &BANDS_HZ),
        }
    }
}

/// The text of a value field is not a number from 0 to 1.5 ([`PanelType::parse_point`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAnAlpha;

impl PanelType {
    /// A type with `octave` at the six octave centres, every other frequency blank and no
    /// scattering values.
    pub fn new(id: u32, name: &str, octave: Bands) -> Self {
        let mut alpha = [None; PANEL_TYPE_POINTS];
        for (&i, a) in PANEL_TYPE_OCTAVE_POINTS.iter().zip(octave) {
            alpha[i] = Some(a);
        }
        Self { id, name: name.to_string(), alpha, scattering: [None; NB] }
    }

    /// Whether the value at position `i` of [`PANEL_TYPE_HZ`] must be filled in.
    pub fn is_required(i: usize) -> bool {
        PANEL_TYPE_OCTAVE_POINTS.contains(&i)
    }

    /// Whether `a` is an absorption or scattering coefficient a type accepts.
    pub fn accepts(a: f64) -> bool {
        a.is_finite() && (PANEL_TYPE_ALPHA_RANGE.0..=PANEL_TYPE_ALPHA_RANGE.1).contains(&a)
    }

    /// Whether the type can be used: an id, every octave centre filled in, every value in range.
    pub fn is_valid(&self) -> bool {
        (1..=PANEL_TYPE_MAX_ID).contains(&self.id)
            && PANEL_TYPE_OCTAVE_POINTS.iter().all(|&i| self.alpha[i].is_some())
            && self.alpha.iter().chain(&self.scattering).flatten().all(|&a| Self::accepts(a))
    }

    /// Set (or with `None` blank) the value at position `i` of [`PANEL_TYPE_HZ`]. Refused
    /// (`false`, nothing changed) for a value out of range or blanking an octave centre.
    pub fn set_point(&mut self, i: usize, value: Option<f64>) -> bool {
        let ok = match value {
            Some(a) => Self::accepts(a),
            None => !Self::is_required(i),
        };
        if i >= PANEL_TYPE_POINTS || !ok {
            return false;
        }
        // Minus zero is zero.
        self.alpha[i] = value.map(|a| a + 0.0);
        true
    }

    /// Set (or with `None` blank) the scattering coefficient of octave band `band`. Refused
    /// (`false`, nothing changed) for a value out of range.
    pub fn set_scattering(&mut self, band: usize, value: Option<f64>) -> bool {
        if band >= NB || value.is_some_and(|s| !Self::accepts(s)) {
            return false;
        }
        self.scattering[band] = value.map(|s| s + 0.0);
        true
    }

    /// The text of a value field as a point: `Ok(None)` for a blank field, `Err` for anything
    /// that is not a number in range. A decimal comma is accepted.
    pub fn parse_point(text: &str) -> Result<Option<f64>, NotAnAlpha> {
        let t = text.trim();
        if t.is_empty() {
            return Ok(None);
        }
        match t.replace(',', ".").parse::<f64>() {
            // Minus zero ("-0") is zero.
            Ok(a) if Self::accepts(a) => Ok(Some(a + 0.0)),
            _ => Err(NotAnAlpha),
        }
    }

    /// The name shown for the type: its name, or "Panel type 3" if that is blank.
    pub fn label(&self) -> String {
        match self.name.trim() {
            "" => format!("Panel type {}", self.id),
            name => name.to_string(),
        }
    }

    /// The values entered: `(Hz, absorption coefficient)`, lowest frequency first.
    fn points(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        PANEL_TYPE_HZ.iter().zip(&self.alpha).filter_map(|(&hz, a)| a.map(|a| (hz, a)))
    }

    /// Absorption per octave band as typed (it can be above 1): the mean of the values entered
    /// at the band's centre and at the third-octave either side of it. `None` if an octave
    /// centre is blank.
    pub fn octave_alpha_typed(&self) -> Option<Bands> {
        let mut out = [0.0; NB];
        for (o, &c) in out.iter_mut().zip(&PANEL_TYPE_OCTAVE_POINTS) {
            self.alpha[c]?;
            let (sum, n) = self.alpha[c - 1..=c + 1].iter().flatten().fold((0.0, 0.0), |(s, n), &a| (s + a, n + 1.0));
            *o = sum / n;
        }
        Some(out)
    }

    /// Absorption per octave band as the calculations use it: [`Self::octave_alpha_typed`]
    /// limited to [`PANEL_TYPE_ALPHA_LIMIT`].
    pub fn octave_alpha(&self) -> Option<Bands> {
        self.octave_alpha_typed().map(|a| a.map(|v| v.clamp(0.0, PANEL_TYPE_ALPHA_LIMIT)))
    }

    /// Scattering per octave band as the calculations use it: the values typed, limited to
    /// [`PANEL_TYPE_ALPHA_LIMIT`], and `built_in` where there is none.
    pub fn octave_scattering(&self, built_in: Bands) -> Bands {
        std::array::from_fn(|b| self.scattering[b].map_or(built_in[b], |s| s.clamp(0.0, PANEL_TYPE_ALPHA_LIMIT)))
    }

    /// Whether the scattering typed makes the type a diffuser: from 500 Hz to 4 kHz it scatters
    /// at least [`DIFFUSER_SCATTERING`] on average, blank bands counting as none.
    pub fn is_diffuser(&self) -> bool {
        let mean = self.octave_scattering([0.0; NB])[2..].iter().sum::<f64>() / (NB - 2) as f64;
        // The sum of values typed with two decimals can come out just below the exact one.
        mean >= DIFFUSER_SCATTERING - 1e-9
    }

    /// The lowest octave band, Hz, in which a diffuser works: where it scatters at least
    /// [`DIFFUSER_SCATTERING`]. `None` for a type that is no diffuser.
    pub fn diffuser_from_hz(&self) -> Option<f64> {
        let scattering = self.octave_scattering([0.0; NB]);
        let lowest = scattering.iter().position(|&s| s >= DIFFUSER_SCATTERING - 1e-9)?;
        self.is_diffuser().then_some(BANDS_HZ[lowest])
    }

    /// A rough estimate of the scattering per octave band of a surface whose pattern repeats
    /// every `width_m`, for a diffuser without test values. It rises with the frequency from 0.1
    /// to 0.55 and is halfway where the pattern is half a wavelength wide: the best guess of
    /// Vorländer and Feistel, "Show your scattering coefficients" (Proc. Mtgs. Acoust. 50,
    /// 015003, 2022, p. 7), who give 0.5 to 0.6 as the upper end. They give no formula; the
    /// exponent of 3 is ours, chosen to follow the example they draw (their Fig. 9) to about
    /// 0.04. A deep purpose-made diffuser can scatter more than this at high frequencies, and a
    /// pattern much shallower than it is wide scatters less. `None` for a width out of
    /// [`PANEL_TYPE_PATTERN_RANGE_M`].
    pub fn scattering_of_pattern(width_m: f64) -> Option<Bands> {
        let (lo, hi) = PANEL_TYPE_PATTERN_RANGE_M;
        if !(lo..=hi).contains(&width_m) {
            return None;
        }
        let (small, large) = PATTERN_SCATTERING;
        Some(BANDS_HZ.map(|f| {
            let half_waves = 2.0 * width_m * f / crate::SPEED_OF_SOUND;
            let s = small + (large - small) / (1.0 + half_waves.powi(-3));
            (100.0 * s).round() / 100.0
        }))
    }

    /// Absorption at `f_hz` for modal damping: a straight line on a log-frequency axis between
    /// the values entered, falling as `f²` below the lowest of them and level above the highest,
    /// limited to [`PANEL_TYPE_ALPHA_LIMIT`].
    pub fn bass_alpha(&self, f_hz: f64) -> f64 {
        if !f_hz.is_finite() || f_hz <= 0.0 {
            return 0.0;
        }
        let mut below: Option<(f64, f64)> = None;
        let mut value = None;
        for (hz, a) in self.points() {
            if f_hz <= hz {
                value = Some(match below {
                    Some((hz0, a0)) => a0 + (f_hz / hz0).ln() / (hz / hz0).ln() * (a - a0),
                    None => a * (f_hz / hz).powi(2),
                });
                break;
            }
            below = Some((hz, a));
        }
        value.or(below.map(|(_, a)| a)).unwrap_or(0.0).clamp(0.0, PANEL_TYPE_ALPHA_LIMIT)
    }
}

/// The type the treatment object `o` takes its absorption from: `None` (the built-in values of
/// its kind) if it has none, is not a treatment object, or its type is missing from `types` or
/// not valid.
pub fn panel_type_of<'a>(types: &'a [PanelType], o: &RoomObject) -> Option<&'a PanelType> {
    let id = o.panel_type.filter(|_| o.kind.is_treatment())?;
    types.iter().find(|t| t.id == id).filter(|t| t.is_valid())
}

/// A panel type for the tests, with the values of a test report at every frequency from 50 Hz
/// to 5 kHz.
#[cfg(test)]
pub(crate) fn report_type(id: u32) -> PanelType {
    let values = [
        0.09, 0.14, 0.14, 0.57, 0.64, 0.84, 1.08, 1.19, 1.22, 1.24, 1.24, 1.12, 1.15, 1.09, 1.07, 1.07, 1.03, 1.05,
        1.04, 1.04, 1.04,
    ];
    PanelType { id, name: "Report".into(), alpha: values.map(Some), scattering: [None; NB] }
}

impl Layout {
    /// The panel type with `id`.
    pub fn panel_type(&self, id: u32) -> Option<&PanelType> {
        self.panel_types.iter().find(|t| t.id == id)
    }

    /// The type object `o` takes its absorption from ([`panel_type_of`]).
    pub fn panel_type_of(&self, o: &RoomObject) -> Option<&PanelType> {
        panel_type_of(&self.panel_types, o)
    }

    /// How many objects use the panel type `id`.
    pub fn panel_type_users(&self, id: u32) -> usize {
        self.objects.iter().filter(|o| o.panel_type == Some(id)).count()
    }

    /// Whether a type other than the one at position `skip` of [`Layout::panel_types`] is shown
    /// under `name` ([`PanelType::label`]), or `name` is one of the chooser's own entries
    /// ([`PANEL_TYPE_BUILT_IN`], [`PANEL_TYPE_ADD_BASIC`]).
    fn panel_type_name_taken(&self, name: &str, skip: Option<usize>) -> bool {
        is_reserved_panel_type_name(name)
            || self.panel_types.iter().enumerate().any(|(at, t)| Some(at) != skip && t.label() == name)
    }

    /// `base`, or `base` with the first number after it that makes a name no type but the one
    /// at position `skip` is shown under.
    fn free_panel_type_name(&self, base: &str, skip: Option<usize>) -> String {
        if !self.panel_type_name_taken(base, skip) {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} {n}")).find(|name| !self.panel_type_name_taken(name, skip)).unwrap_or_default()
    }

    /// An id no type has: one above the highest, or the lowest free one once that is used up.
    fn next_panel_type_id(&self) -> u32 {
        let taken = |id: u32| self.panel_types.iter().any(|t| t.id == id);
        match self.panel_types.iter().map(|t| t.id).max().unwrap_or(0).checked_add(1) {
            Some(id) if id <= PANEL_TYPE_MAX_ID => id,
            _ => (1..=PANEL_TYPE_MAX_ID).find(|&id| !taken(id)).unwrap_or(0),
        }
    }

    /// Add a panel type named `name` (blank: "Panel type"; a number is added if the name is
    /// taken) and return its id. It starts with the octave values of the built-in 10 cm panel.
    pub fn add_panel_type(&mut self, name: &str) -> u32 {
        let id = self.next_panel_type_id();
        let base = match name.trim() {
            "" => "Panel type",
            name => name,
        };
        let name = self.free_panel_type_name(base, None);
        self.panel_types.push(PanelType::new(id, &name, crate::treatment::PANEL_10_MAT.alpha));
        id
    }

    /// The ready-made diffuser of the layout, as long as its name (with a number, if it got one)
    /// and values are as they were added. A copy has a name of its own and is not it.
    pub fn basic_diffuser(&self) -> Option<u32> {
        let (alpha, scattering) = BASIC_DIFFUSER_BANDS;
        let named = |name: &str| {
            name.strip_prefix(BASIC_DIFFUSER).is_some_and(|n| {
                n.is_empty()
                    || n.strip_prefix(' ').is_some_and(|digits| {
                        !digits.starts_with('0')
                            && digits.bytes().all(|b| b.is_ascii_digit())
                            && digits.parse::<u32>().is_ok_and(|k| k >= 2)
                    })
            })
        };
        let same = |t: &&PanelType| {
            named(&t.name)
                && **t == PanelType { scattering: scattering.map(Some), ..PanelType::new(t.id, &t.name, alpha) }
        };
        self.panel_types.iter().find(same).map(|t| t.id)
    }

    /// The id of the ready-made diffuser, a panel type with typical values for those who have no
    /// test report. It is added if the layout does not have it, or has it with other values, and
    /// can then be edited like any type.
    pub fn add_basic_diffuser(&mut self) -> u32 {
        if let Some(id) = self.basic_diffuser() {
            return id;
        }
        let (alpha, scattering) = BASIC_DIFFUSER_BANDS;
        let id = self.next_panel_type_id();
        let name = self.free_panel_type_name(BASIC_DIFFUSER, None);
        self.panel_types.push(PanelType { scattering: scattering.map(Some), ..PanelType::new(id, &name, alpha) });
        id
    }

    /// Add a copy of the panel type `id`, placed after it, and return the copy's id.
    pub fn duplicate_panel_type(&mut self, id: u32) -> Option<u32> {
        let at = self.panel_types.iter().position(|t| t.id == id)?;
        let new_id = self.next_panel_type_id();
        let name = self.free_panel_type_name(&format!("{} copy", self.panel_types[at].label()), None);
        let copy = PanelType { id: new_id, name, ..self.panel_types[at].clone() };
        self.panel_types.insert(at + 1, copy);
        Some(new_id)
    }

    /// Rename the panel type `id`. Refused (`false`) for a blank name, one another type is
    /// shown under ([`PanelType::label`]) and the chooser's own entry ([`PANEL_TYPE_BUILT_IN`]).
    pub fn rename_panel_type(&mut self, id: u32, name: &str) -> bool {
        let name = name.trim();
        let Some(at) = self.panel_types.iter().position(|t| t.id == id) else { return false };
        if name.is_empty() || self.panel_type_name_taken(name, Some(at)) {
            return false;
        }
        self.panel_types[at].name = name.to_string();
        true
    }

    /// Set or blank one value of the panel type `id` ([`PanelType::set_point`]).
    pub fn set_panel_type_point(&mut self, id: u32, i: usize, value: Option<f64>) -> bool {
        self.panel_types.iter_mut().find(|t| t.id == id).is_some_and(|t| t.set_point(i, value))
    }

    /// Set or blank one scattering value of the panel type `id` ([`PanelType::set_scattering`]).
    pub fn set_panel_type_scattering(&mut self, id: u32, band: usize, value: Option<f64>) -> bool {
        self.panel_types.iter_mut().find(|t| t.id == id).is_some_and(|t| t.set_scattering(band, value))
    }

    /// Replace the scattering values of the panel type `id` with those estimated from the width
    /// of its pattern ([`PanelType::scattering_of_pattern`]).
    pub fn estimate_panel_type_scattering(&mut self, id: u32, width_m: f64) -> bool {
        let Some(estimate) = PanelType::scattering_of_pattern(width_m) else { return false };
        let Some(t) = self.panel_types.iter_mut().find(|t| t.id == id) else { return false };
        t.scattering = estimate.map(Some);
        true
    }

    /// Delete the panel type `id`; the objects that used it go back to their built-in values.
    pub fn delete_panel_type(&mut self, id: u32) -> bool {
        let n = self.panel_types.len();
        self.panel_types.retain(|t| t.id != id);
        self.sanitize_panel_types();
        self.panel_types.len() != n
    }

    /// Give the object at `index` the panel type `id` (`None`: its built-in values). Refused
    /// (`false`) for an object that is not a treatment piece or a type that does not exist.
    pub fn set_object_panel_type(&mut self, index: usize, id: Option<u32>) -> bool {
        let known = id.is_none_or(|id| self.panel_type(id).is_some());
        match self.objects.get_mut(index) {
            Some(o) if known && o.kind.is_treatment() => {
                o.panel_type = id;
                true
            }
            _ => false,
        }
    }

    /// Make the panel types safe to use (after loading a file): types that are not valid or
    /// repeat an earlier id are dropped, and objects forget a type that does not exist or that
    /// their kind cannot have. Names lose the spaces around them, and a type shown under the
    /// name of an earlier one, or under the chooser's own entry ([`PANEL_TYPE_BUILT_IN`]), gets a
    /// number after its name, as a new type does; ids stay as they are.
    pub fn sanitize_panel_types(&mut self) {
        if self.panel_types.is_empty() && self.objects.iter().all(|o| o.panel_type.is_none()) {
            return;
        }
        let mut seen = Vec::with_capacity(self.panel_types.len());
        self.panel_types.retain(|t| {
            let keep = t.is_valid() && !seen.contains(&t.id);
            if keep {
                seen.push(t.id);
            }
            keep
        });
        for at in 0..self.panel_types.len() {
            let label = self.panel_types[at].label();
            let repeats =
                is_reserved_panel_type_name(&label) || self.panel_types[..at].iter().any(|t| t.label() == label);
            if repeats {
                self.panel_types[at].name = self.free_panel_type_name(&label, Some(at));
            } else if self.panel_types[at].name.trim().len() != self.panel_types[at].name.len() {
                self.panel_types[at].name = self.panel_types[at].name.trim().to_string();
            }
        }
        let types = &self.panel_types;
        for o in &mut self.objects {
            o.panel_type = o.panel_type.filter(|&id| o.kind.is_treatment() && types.iter().any(|t| t.id == id));
        }
    }
}

#[cfg(test)]
#[path = "panel_type_tests.rs"]
mod tests;
