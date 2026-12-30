//! What a sport gives the league math, and nothing else about it.
//!
//! The fantasy crate seats lineups, plans pickups, finds trades and plays a season out for any sport:
//! it asks what a player is worth on a day under a league's scoring and how likely he is to play it,
//! never what the stats behind that are. A sport answers by implementing [`Source`]. Basketball's is
//! `basketball/`, over the pricing engine; football's is `football/`. Baseball has none yet: its leagues
//! read, and nobody in them is priced.
//!
//! **A day is a lineup.** Everything is filed under the day a lineup is set for. In basketball that is
//! a calendar day. In football a lineup covers a week, so a week is one lineup day, filed under the
//! Tuesday it opens on, however many days its games are spread over. A football matchup is then a
//! calendar week with one lineup in it, and little downstream has to know. What counts lineup days
//! between two dates asks the sport ([`Sport::periods_between`]), and what says when a game is reads
//! the game's own date where it has one.
//!
//! **A board's slots are ESPN's ids**, and each sport has its own ([`slots`]).
//!
//! **Adding a sport**: a variant of [`Sport`] and its slots, a crate that implements [`Source`], and
//! one arm where the service picks a source (`optimizer/src/sources.rs`).

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod normal;
pub mod slots;
pub mod spread;

/// The sports a league can play. A request that names none is basketball's, as every request was
/// before there was a second one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Sport {
    #[default]
    Nba,
    Nfl,
    /// An answer names it only to a caller that asked about baseball, so nobody meets the word first.
    #[schemars(extend("x-readers-first" = true))]
    Mlb,
}

impl Sport {
    /// Its key on the wire and in the database.
    pub fn key(self) -> &'static str {
        match self {
            Sport::Nba => "nba",
            Sport::Nfl => "nfl",
            Sport::Mlb => "mlb",
        }
    }

    /// The sport of a message that names none, which an answer leaves out.
    pub fn is_default(&self) -> bool {
        *self == Sport::default()
    }

    /// How many lineup days `day` comes after `from`.
    pub fn periods_between(self, from: NaiveDate, day: NaiveDate) -> i64 {
        (day - from).num_days().div_euclid(self.days_per_period())
    }

    /// The date of the lineup day `n` after `from`; none past the last date there is.
    pub fn period_after(self, from: NaiveDate, n: i64) -> Option<NaiveDate> {
        let days = Duration::try_days(n.checked_mul(self.days_per_period())?)?;
        from.checked_add_signed(days)
    }

    /// How many periods a game has, and how many minutes each lasts. An inning has no clock: it counts
    /// as one, and nobody says how much of it is left.
    pub fn periods(self) -> (i64, f64) {
        match self {
            Sport::Nba => (4, 12.0),
            Sport::Nfl => (4, 15.0),
            Sport::Mlb => (9, 1.0),
        }
    }

    /// How far its scores stray from what they are projected at. Basketball's are the prototype's, not
    /// calibrated yet. Football's are what 2019 to 2026 came to, on lineups shared out by projection
    /// and kept for six weeks (`football::fit`): a week projected at 115 lands within about 20 points of it.
    /// Baseball's week is what `spread` was measured on, in the points of ESPN's default league; how far
    /// off a roster is for a season is a guess, until there are projections of ours to hold it against.
    pub fn noise(self) -> Noise {
        match self {
            Sport::Nba => Noise {
                week: 0.08,
                team: 0.03,
            },
            Sport::Nfl => Noise {
                week: 0.17,
                team: 0.09,
            },
            Sport::Mlb => Noise {
                week: 0.17,
                team: 0.04,
            },
        }
    }
}

/// Points per stat for one position only: `{"D/ST": {"sack": 1.0}}`.
pub type PositionWeights = BTreeMap<String, BTreeMap<String, f64>>;

/// What a league pays for: points per stat, by the sport's stat keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scoring {
    pub weights: BTreeMap<String, f64>,
    /// Weights that hold for one position in place of `weights`' own (a league that pays tight ends
    /// more for a catch, or only defenses for a sack), by the sport's position name.
    pub position_weights: PositionWeights,
    /// Added to a player's value: where a category league's starts, for each kind of player the sport has
    /// (`Source::pools`). Empty in a points league, whose value starts at nothing.
    pub offsets: Vec<f64>,
}

impl Scoring {
    /// A points league's.
    pub fn points(weights: &BTreeMap<String, f64>) -> Scoring {
        Scoring {
            weights: weights.clone(),
            ..Scoring::default()
        }
    }

    /// What one of a stat is worth to a player at `position`.
    pub fn weight(&self, stat: &str, position: Option<&str>) -> f64 {
        position
            .and_then(|p| self.position_weights.get(p))
            .and_then(|own| own.get(stat))
            .or_else(|| self.weights.get(stat))
            .copied()
            .unwrap_or(0.0)
    }

    /// Where the value of a player of a kind starts, by its place in `Source::pools`.
    pub fn offset(&self, kind: usize) -> f64 {
        self.offsets.get(kind).copied().unwrap_or(0.0)
    }
}

/// What a player is worth on one lineup day if he plays, and the chance he does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Night {
    pub value: f64,
    pub chance: f64,
}

/// A player priced under a league's scoring.
pub struct Projected<'a> {
    pub team: Option<String>,
    /// His value and chance on a given day (one of his team's).
    pub on: Box<dyn Fn(NaiveDate) -> Night + Send + Sync + 'a>,
    /// His value per game when he plays, for one with no chance left.
    pub per_game: f64,
}

/// What a player is expected to record in a game, by the sport's stat keys.
pub type StatLine = BTreeMap<&'static str, f64>;

/// One game's line, and the chance he plays it.
#[derive(Clone, Debug, PartialEq)]
pub struct NightLine {
    pub line: StatLine,
    pub chance: f64,
}

/// How far a team's score strays from what it was projected at, as shares (standard deviations).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Noise {
    /// A typical week's score strays by this share of itself.
    pub week: f64,
    /// A roster's projection is off by this share for the whole season, all its weeks together.
    pub team: f64,
}

/// A sport's schedule and its model of its players.
pub trait Source {
    /// The first day its schedule covers.
    fn known_from(&self) -> NaiveDate;
    /// The lineup days each team plays on, sorted.
    fn team_nights(&self, team: &str) -> &[NaiveDate];
    /// Every team that plays on any day from `known_from`.
    fn teams(&self) -> Vec<&str>;
    /// The stats a league's weight may be on.
    fn stats(&self) -> Vec<&'static str>;
    /// Its players priced under one league's scoring. A weight on a stat it doesn't know counts for
    /// nothing: whoever has to refuse one asks `stats` first.
    fn pricer(&self, scoring: &Scoring) -> Box<dyn Pricer + '_>;
    /// Every player it projects, at his line per game played: the pools a category league's value is
    /// z-scored over, one for each kind of player that is only measured against his own: baseball's
    /// hitters and pitchers. Their stats have no name in common, and a line holds those of its kind, so
    /// one who does both is in both with half of what he does. Empty where the sport has no category
    /// leagues.
    fn pools(&self) -> Vec<Vec<StatLine>> {
        Vec::new()
    }
    /// What he is expected to record on a day (one of his team's); None when it doesn't project him.
    fn line_on(&self, _player_id: i64, _day: NaiveDate) -> Option<NightLine> {
        None
    }
}

/// A sport's players under one league's scoring.
pub trait Pricer {
    /// None: the model has no projection of him.
    fn player(&self, player_id: i64) -> Option<Projected<'_>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_pays_its_own_weight_and_the_leagues_for_the_rest() {
        let weights: BTreeMap<String, f64> =
            [("rec".to_string(), 1.0), ("rec_yds".to_string(), 0.1)].into();
        let mut scoring = Scoring::points(&weights);
        scoring
            .position_weights
            .insert("TE".into(), [("rec".to_string(), 1.5)].into());
        assert_eq!(scoring.weight("rec", Some("TE")), 1.5);
        assert_eq!(scoring.weight("rec_yds", Some("TE")), 0.1);
        assert_eq!(scoring.weight("rec", Some("WR")), 1.0);
        assert_eq!(scoring.weight("rec", None), 1.0);
        assert_eq!(scoring.weight("sack", Some("WR")), 0.0);
    }

    #[test]
    fn a_lineup_day_is_a_day_in_basketball_and_a_week_in_football() {
        let on = |day: &str| day.parse::<NaiveDate>().unwrap();
        let (first, next) = (on("2026-12-22"), on("2026-12-29"));
        assert_eq!(Sport::Nba.periods_between(first, next), 7);
        assert_eq!(Sport::Nfl.periods_between(first, next), 1);
        // Monday night's game is still in the week that opened on Tuesday.
        assert_eq!(Sport::Nfl.periods_between(first, on("2026-12-28")), 0);
        assert_eq!(Sport::Nfl.periods_between(first, on("2026-12-21")), -1);
        for sport in [Sport::Nba, Sport::Nfl, Sport::Mlb] {
            let n = sport.periods_between(first, next);
            assert_eq!(sport.period_after(first, n), Some(next));
        }
        assert_eq!(Sport::Nfl.period_after(first, i64::MAX), None);
    }

    #[test]
    fn a_request_that_names_no_sport_is_basketballs() {
        assert_eq!(Sport::default(), Sport::Nba);
        assert_eq!(
            serde_json::from_str::<Sport>("\"nfl\"").unwrap(),
            Sport::Nfl
        );
        assert_eq!(
            serde_json::to_string(&Sport::Nba).unwrap(),
            format!("\"{}\"", Sport::Nba.key())
        );
        assert_eq!(
            serde_json::to_string(&Sport::Mlb).unwrap(),
            format!("\"{}\"", Sport::Mlb.key())
        );
    }
}
