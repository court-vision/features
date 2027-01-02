//! What a sport gives the league math, and nothing else about it.
//!
//! The fantasy crate seats lineups, plans pickups, finds trades and plays a season out for any sport:
//! it asks what a player is worth on a day under a league's scoring and how likely he is to play it,
//! never what the stats behind that are. A sport answers by implementing [`Source`]. Basketball's is
//! `basketball/`, over the pricing engine; football's is `football/` and baseball's `baseball/`, each a
//! model of its own over its sport's tables, which [`pricing`] keeps built.
//!
//! **A day is a lineup.** Everything is filed under the day a lineup is set for. In basketball that is
//! a calendar day. In football a lineup covers a week, so a week is one lineup day, filed under the
//! Tuesday it opens on, however many days its games are spread over. A football matchup is then a
//! calendar week with one lineup in it, and little downstream has to know. What counts lineup days
//! between two dates asks the sport ([`Sport::periods_between`]), and what says when a game is reads
//! the game's own date where it has one.
//!
//! **Who plays is asked of the player.** His team's schedule says on which days he may, and the source
//! says of him, day by day, whether one is his and how likely he is to play it ([`Projected::on`]). In
//! basketball every day of his team's is his. A starting pitcher has one in five.
//!
//! **A value depends on the slot** where a sport has two kinds of player ([`ByKind`]), and it can be below
//! nothing where a bad game costs points. An empty slot is worth more than that, so nobody is seated at it.
//!
//! **A board's slots are ESPN's ids**, and each sport has its own ([`slots`]).
//!
//! **Adding a sport**: a variant of [`Sport`] and its slots, a crate that implements [`Source`], and
//! one arm where the service picks a source (`optimizer/src/sources.rs`).

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod linear;
pub mod normal;
pub mod pricing;
pub mod slots;
pub mod spread;
pub mod tables;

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

    /// How many games a team plays in a season.
    pub fn season_games(self) -> f64 {
        match self {
            Sport::Nba => 82.0,
            Sport::Nfl => 17.0,
            Sport::Mlb => 162.0,
        }
    }

    /// Whether a player of a kind (`Slots::player_kind`) can play whenever his team does. A baseball
    /// pitcher takes his turn.
    pub fn plays_daily(self, kind: usize) -> bool {
        !(self == Sport::Mlb && kind == 1)
    }

    /// The stat that says he started, for the kind of player who takes turns (`plays_daily`): a pitcher's. None in a
    /// sport where everybody plays whenever his team does.
    pub fn turn_stat(self) -> Option<&'static str> {
        (self == Sport::Mlb).then_some("gs")
    }

    /// What a kind of player has in his line as soon as he is in a game as one, where he may be in it as another: a
    /// pitcher's batters, a hitter's times at bat. Empty in a sport with one kind.
    pub fn first_stats(self, kind: usize) -> &'static [&'static str] {
        match (self, kind) {
            (Sport::Mlb, 0) => &["g", "pa", "ab", "r", "sb"],
            (Sport::Mlb, _) => &["p_g", "gs", "tbf", "outs"],
            _ => &[],
        }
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
    /// calibrated yet. Football's and baseball's are what past seasons came to, on lineups shared out by
    /// projection and kept for six weeks (`football::fit` on 2019 to 2026, `baseball::backtest` on 2022 and
    /// 2023): a football week projected at 115 lands within about 20 points of it.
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
                week: 0.19,
                team: 0.06,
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
    /// Of one game. Below 0 where the sport lets a game cost points.
    pub value: f64,
    /// Where his team plays twice that day, of both games together, so up to 2: the games he is
    /// expected to play.
    pub chance: f64,
}

impl Night {
    /// A lineup day with more than one game, from each: what they are worth together, and the games he
    /// is expected to play. None without a game he may play.
    pub fn of_games(games: &[Night]) -> Option<Night> {
        let chance: f64 = games.iter().map(|g| g.chance).sum();
        match games {
            [] => None,
            [one] => Some(*one),
            _ if chance > 0.0 => {
                let value = games.iter().map(Night::expected).sum::<f64>() / chance;
                Some(Night { value, chance })
            }
            [first, ..] => Some(Night { chance, ..*first }),
        }
    }

    /// What he is expected to add to a lineup he is in.
    pub fn expected(&self) -> f64 {
        self.value * self.chance
    }

    /// What he is expected to add to a lineup that leaves him out when he would cost it points.
    pub fn worth(&self) -> f64 {
        let expected = self.expected();
        // not `max`, which would make a number of one that isn't
        if expected < 0.0 {
            0.0
        } else {
            expected
        }
    }
}

/// The most kinds of player a sport has.
pub const KINDS: usize = 2;

/// A player's lineup day by the kind of slot he is in (`Slots::player_kind`). A pitcher's day counts in a
/// pitcher's slot only, and one who hits and pitches is worth something else in each. Empty: no game of
/// that day is his.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ByKind([Option<Night>; KINDS]);

impl ByKind {
    /// A day of a sport with one kind of player.
    pub fn only(night: Night) -> ByKind {
        ByKind::default().and(0, night)
    }

    /// The same day with what he is worth in the slots of a kind.
    pub fn and(mut self, kind: usize, night: Night) -> ByKind {
        self.0[kind] = Some(night);
        self
    }

    /// His day in the slots of a kind; None when he adds nothing there.
    pub fn in_kind(&self, kind: usize) -> Option<Night> {
        self.0.get(kind).copied().flatten()
    }

    /// The kinds he has a day in.
    pub fn kinds(&self) -> impl Iterator<Item = (usize, Night)> + '_ {
        let of = |(kind, night): (usize, &Option<Night>)| night.map(|n| (kind, n));
        self.0.iter().enumerate().filter_map(of)
    }

    /// His day in the kind he is expected to add the most in; None on a day with no game of his.
    pub fn night(&self) -> Option<Night> {
        self.best().map(|(_, night)| night)
    }

    /// The kind he is expected to add the most in, and his day in it.
    pub fn best(&self) -> Option<(usize, Night)> {
        let mut kinds = self.kinds();
        let first = kinds.next()?;
        Some(kinds.fold(first, |best, other| {
            if other.1.expected() > best.1.expected() {
                other
            } else {
                best
            }
        }))
    }
}

/// A player priced under a league's scoring.
pub struct Projected<'a> {
    pub team: Option<String>,
    /// What a given day (one of his team's) holds for him.
    pub on: Box<dyn Fn(NaiveDate) -> ByKind + Send + Sync + 'a>,
    /// His value per game when he plays, for one with no chance left.
    pub per_game: f64,
}

/// What a player is expected to record in a game, by the sport's stat keys.
pub type StatLine = BTreeMap<&'static str, f64>;

/// One game's line, and the chance he plays it. On a day with two games, as `Night` has it.
#[derive(Clone, Debug, PartialEq)]
pub struct NightLine {
    pub line: StatLine,
    pub chance: f64,
}

/// What a player is expected to do over the rest of the season, in the slots of one kind (`ByKind`): one
/// who hits and pitches has two.
#[derive(Clone, Debug, PartialEq)]
pub struct SeasonLine {
    pub player_id: i64,
    pub kind: usize,
    /// The one he is listed at first.
    pub position: String,
    /// None for one nobody has signed.
    pub team: Option<String>,
    /// Of a game he plays.
    pub line: StatLine,
    /// How many of those are expected of him.
    pub games: f64,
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
    /// The lineup days each team plays on, sorted, each once however many games it has. Which of them are
    /// a player's is `Projected::on`'s word.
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
    /// What he is expected to record on a day of his, in the slots of a kind (`ByKind`); None when it
    /// doesn't project him in it.
    fn line_on(&self, _player_id: i64, _day: NaiveDate, _kind: usize) -> Option<NightLine> {
        None
    }
    /// What everybody has still to do in a season, by the name its league gives it: the pool a draft board values.
    /// Empty for another season than its own, for basketball, whose board is sent its players, and in a sport that
    /// has no draft board yet.
    fn seasons(&self, _season: &str) -> Vec<SeasonLine> {
        Vec::new()
    }
    /// Whether it has that day of his, and no line (`line_on`) is its answer: most days aren't a starting pitcher's.
    /// False in a sport that has a line of everybody it projects on every day his team plays.
    fn knows(&self, _player_id: i64, _day: NaiveDate) -> bool {
        false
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
    fn two_games_in_a_day_add_up() {
        let (early, late) = (
            Night {
                value: 4.0,
                chance: 0.9,
            },
            Night {
                value: 3.0,
                chance: 0.6,
            },
        );
        assert_eq!(Night::of_games(&[early]), Some(early));
        let both = Night::of_games(&[early, late]).unwrap();
        assert!((both.expected() - (early.expected() + late.expected())).abs() < 1e-12);
        assert!((both.chance - 1.5).abs() < 1e-12);
        assert!(both.value < 4.0 && both.value > 3.0);
        assert_eq!(
            Night {
                value: -2.0,
                chance: 0.9
            }
            .worth(),
            0.0
        );
        assert_eq!(Night::of_games(&[]), None);
        // he sits both: what one is worth is still said
        let sits = Night {
            value: 4.0,
            chance: 0.0,
        };
        assert_eq!(Night::of_games(&[sits, sits]), Some(sits));
    }

    #[test]
    fn a_day_is_worth_the_most_in_the_kind_he_is_expected_to_add_more_in() {
        let (bat, start) = (
            Night {
                value: 4.0,
                chance: 1.0,
            },
            Night {
                value: 15.0,
                chance: 0.2,
            },
        );
        let day = ByKind::default().and(0, bat).and(1, start);
        assert_eq!(day.best(), Some((0, bat)));
        let named = Night {
            chance: 1.0,
            ..start
        };
        assert_eq!(day.and(1, named).best(), Some((1, named)));
        assert_eq!(day.in_kind(1), Some(start));
        assert_eq!(ByKind::only(bat).in_kind(1), None);
        assert_eq!(ByKind::default().best(), None);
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
