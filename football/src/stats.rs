//! The stats of a football line, by the keys the whole app knows them by (cv-core's `sports/nfl.py`).
//!
//! A line holds what can be counted. What a league may also pay for and a line can't hold, a 100-yard
//! game or the points a defense allows, is a chance worked out from it (`worth`).

use std::borrow::Cow;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

pub const N: usize = 35;
pub const KEYS: [&str; N] = [
    "pass_att",
    "pass_cmp",
    "pass_yds",
    "pass_td",
    "pass_2pt",
    "pass_int",
    "sacked",
    "rush_att",
    "rush_yds",
    "rush_td",
    "rush_2pt",
    "targets",
    "rec",
    "rec_yds",
    "rec_td",
    "rec_2pt",
    "fum_lost",
    "fum_td",
    "ret_td",
    "ret_yds",
    "fg_0_39",
    "fg_40_49",
    "fg_50",
    "fg_miss",
    "pat",
    "pat_miss",
    "def_sack",
    "def_int",
    "def_fum_rec",
    "def_ff",
    "def_block",
    "def_safety",
    "def_td",
    "pts_allowed",
    "yds_allowed",
];
pub const PASS_ATT: usize = 0;
pub const PASS_CMP: usize = 1;
pub const PASS_YDS: usize = 2;
pub const PASS_TD: usize = 3;
pub const PASS_2PT: usize = 4;
pub const PASS_INT: usize = 5;
pub const SACKED: usize = 6;
pub const RUSH_ATT: usize = 7;
pub const RUSH_YDS: usize = 8;
pub const RUSH_TD: usize = 9;
pub const RUSH_2PT: usize = 10;
pub const TARGETS: usize = 11;
pub const REC: usize = 12;
pub const REC_YDS: usize = 13;
pub const REC_TD: usize = 14;
pub const REC_2PT: usize = 15;
pub const FUM_LOST: usize = 16;
pub const FUM_TD: usize = 17;
pub const RET_TD: usize = 18;
pub const RET_YDS: usize = 19;
pub const FG_0_39: usize = 20;
pub const FG_40_49: usize = 21;
pub const FG_50: usize = 22;
pub const FG_MISS: usize = 23;
pub const PAT: usize = 24;
pub const PAT_MISS: usize = 25;
pub const DEF_SACK: usize = 26;
pub const DEF_INT: usize = 27;
pub const DEF_FUM_REC: usize = 28;
pub const DEF_FF: usize = 29;
pub const DEF_BLOCK: usize = 30;
pub const DEF_SAFETY: usize = 31;
pub const DEF_TD: usize = 32;
pub const PTS_ALLOWED: usize = 33;
pub const YDS_ALLOWED: usize = 34;

/// A stat line, indexed as `KEYS`.
pub type Line = [f64; N];

/// A stored line (`{stat: count}`, zeros left out). A key it doesn't know is passed over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stored(pub Line);

impl<'de> Deserialize<'de> for Stored {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Stored, D::Error> {
        struct Counts;
        impl<'de> Visitor<'de> for Counts {
            type Value = Stored;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("counts by stat key")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Stored, A::Error> {
                let mut line = [0.0; N];
                while let Some((key, count)) = map.next_entry::<Cow<'de, str>, f64>()? {
                    if let Some(at) = KEYS.iter().position(|k| *k == key) {
                        line[at] = count;
                    }
                }
                Ok(Stored(line))
            }
        }
        from.deserialize_map(Counts)
    }
}

impl Default for Stored {
    fn default() -> Self {
        Stored([0.0; N])
    }
}

impl Stored {
    /// Nothing counted at all.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|n| *n == 0.0)
    }
}

/// The positions the model prices, by the names of `nfl.players.position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Position {
    Qb,
    Rb,
    Wr,
    Te,
    K,
    Dst,
}

impl Position {
    pub const ALL: [Position; 6] = [Position::Qb, Position::Rb, Position::Wr, Position::Te, Position::K, Position::Dst];
    /// The ones who run, throw and catch.
    pub const OFFENSE: [Position; 4] = [Position::Qb, Position::Rb, Position::Wr, Position::Te];

    pub fn of(name: &str) -> Option<Position> {
        Position::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Position::Qb => "QB",
            Position::Rb => "RB",
            Position::Wr => "WR",
            Position::Te => "TE",
            Position::K => "K",
            Position::Dst => "D/ST",
        }
    }
}
