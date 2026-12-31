//! The stats of a baseball line, by the keys the whole app knows them by (cv-core's `sports/mlb.py`).
//!
//! A line holds what can't be worked out from the rest of it. What can, an at bat or a total base, is
//! so many of those (`parts`), and so is what a league pays for it.

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sport::Sport;

/// The two kinds of player, in the order of `sport::ByKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Hitter,
    Pitcher,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Hitter, Kind::Pitcher];

    /// What a line of this kind holds, in its order.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Kind::Hitter => &HITTING,
            Kind::Pitcher => &PITCHING,
        }
    }

    /// Where its line has the times he came to bat, or the batters he faced: what most of it is counted over.
    pub fn chances(self) -> usize {
        match self {
            Kind::Hitter => PA,
            Kind::Pitcher => TBF,
        }
    }

    /// Whether a slot of ESPN's is one that this kind of player scores in.
    pub fn takes(self, slot: i16) -> bool {
        let slots = Sport::Mlb.slots();
        slots.is_active(slot.into()) && slots.player_kind(slot.into()) == self as usize
    }
}

/// The longer of the two lines.
pub const N: usize = 25;
/// A game, or what is expected of one, in the order of its kind's keys.
pub type Line = [f64; N];

const HITTING: [&str; 19] = [
    "g", "pa", "1b", "2b", "3b", "hr", "gshr", "cyc", "r", "rbi", "bb", "ibb", "hbp", "so", "sb", "cs", "sf", "sh",
    "gdp",
];
pub const G: usize = 0;
pub const PA: usize = 1;

const PITCHING: [&str; N] = [
    "p_g", "gs", "tbf", "outs", "w", "l", "qs", "cg", "nh", "pg", "sv", "bs", "hld", "pitches", "k", "p_h", "p_bb",
    "p_ibb", "p_hbp", "p_hr", "p_r", "er", "wp", "balk", "pko",
];
pub const P_G: usize = 0;
pub const GS: usize = 1;
pub const TBF: usize = 2;
pub const OUTS: usize = 3;
pub const PITCHES: usize = 13;

/// A stat worked out from a line's: so many of each.
type Parts = (&'static str, &'static [(&'static str, f64)]);

const HITTING_PARTS: [Parts; 8] = [
    ("ab", &[("pa", 1.0), ("bb", -1.0), ("hbp", -1.0), ("sf", -1.0), ("sh", -1.0)]),
    ("h", &[("1b", 1.0), ("2b", 1.0), ("3b", 1.0), ("hr", 1.0)]),
    ("xbh", &[("2b", 1.0), ("3b", 1.0), ("hr", 1.0)]),
    ("tb", &[("1b", 1.0), ("2b", 2.0), ("3b", 3.0), ("hr", 4.0)]),
    ("nsb", &[("sb", 1.0), ("cs", -1.0)]),
    ("sac", &[("sf", 1.0), ("sh", 1.0)]),
    ("on_base", &[("1b", 1.0), ("2b", 1.0), ("3b", 1.0), ("hr", 1.0), ("bb", 1.0), ("hbp", 1.0)]),
    ("on_base_pa", &[("pa", 1.0), ("sh", -1.0)]),
];
const PITCHING_PARTS: [Parts; 5] = [
    ("svo", &[("sv", 1.0), ("bs", 1.0)]),
    ("svhd", &[("sv", 1.0), ("hld", 1.0)]),
    ("p_on_base", &[("p_h", 1.0), ("p_bb", 1.0), ("p_hbp", 1.0)]),
    ("p_wh", &[("p_h", 1.0), ("p_bb", 1.0)]),
    ("decisions", &[("w", 1.0), ("l", 1.0)]),
];

/// The stats a line of this kind doesn't hold and gives all the same, each with its place and how many of it.
pub fn parts(kind: Kind) -> impl Iterator<Item = (&'static str, Vec<(usize, f64)>)> {
    let all: &[Parts] = match kind {
        Kind::Hitter => &HITTING_PARTS,
        Kind::Pitcher => &PITCHING_PARTS,
    };
    all.iter().map(move |(key, of)| (*key, of.iter().map(|(part, n)| (at(kind, part), *n)).collect()))
}

/// The place of a key in its kind's line.
pub fn at(kind: Kind, key: &str) -> usize {
    kind.keys().iter().position(|k| *k == key).unwrap_or_else(|| panic!("no line holds {key}"))
}

/// A stored line: what he did at bat and what he did on the mound, each only if he did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stored {
    pub bat: Option<Box<[f32; N]>>,
    pub arm: Option<Box<[f32; N]>>,
}

impl Stored {
    pub fn of(&self, kind: Kind) -> Option<&[f32; N]> {
        match kind {
            Kind::Hitter => self.bat.as_deref(),
            Kind::Pitcher => self.arm.as_deref(),
        }
    }
}

/// Read as it is stored, `{stat: count}`. What a line gives by its parts is stored too, and passed over.
impl<'de> Deserialize<'de> for Stored {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Stored, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Stored;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "a stat line, {{stat: count}}")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Stored, M::Error> {
                let mut out = Stored::default();
                while let Some(key) = map.next_key::<std::borrow::Cow<str>>()? {
                    let place = |keys: &[&str]| keys.iter().position(|k| *k == key);
                    if let Some(i) = place(&HITTING) {
                        out.bat.get_or_insert_default()[i] = map.next_value()?;
                    } else if let Some(i) = place(&PITCHING) {
                        out.arm.get_or_insert_default()[i] = map.next_value()?;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(out)
            }
        }
        from.deserialize_map(Keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_by_kind_and_gives_the_rest_by_its_parts() {
        let stored: Stored = serde_json::from_str(
            r#"{"g": 1, "pa": 5, "ab": 4, "h": 2, "1b": 1, "hr": 1, "bb": 1, "tb": 5, "p_g": 1, "outs": 18, "k": 7}"#,
        )
        .unwrap();
        let (bat, arm) = (stored.of(Kind::Hitter).unwrap(), stored.of(Kind::Pitcher).unwrap());
        assert_eq!((bat[PA], arm[OUTS]), (5.0, 18.0));
        let of = |key: &str| {
            let (_, parts) = parts(Kind::Hitter).find(|(k, _)| *k == key).unwrap();
            parts.iter().map(|(i, n)| f64::from(bat[*i]) * n).sum::<f64>()
        };
        assert_eq!(["ab", "h", "tb", "on_base", "on_base_pa"].map(of), [4.0, 2.0, 5.0, 3.0, 5.0]);
        let hitter: Stored = serde_json::from_str(r#"{"g": 1}"#).unwrap();
        assert!(hitter.of(Kind::Pitcher).is_none() && hitter.of(Kind::Hitter).is_some());
    }

    #[test]
    fn the_keys_are_cv_cores() {
        for kind in Kind::ALL {
            for key in kind.keys().iter().copied().chain(parts(kind).map(|(key, _)| key)) {
                assert_eq!(Sport::Mlb.is_rate(key), Some(false), "{key}");
            }
        }
        // a shortstop's slot, a pitcher's, the bench
        assert_eq!([4, 13, 16].map(|slot| Kind::Hitter.takes(slot)), [true, false, false]);
        assert_eq!([4, 13, 16].map(|slot| Kind::Pitcher.takes(slot)), [false, true, false]);
    }
}
