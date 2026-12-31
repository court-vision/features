//! Basketball as the league math reads it: the engine's players under a league's scoring.
//!
//! The engine says what a player will record and knows nothing of fantasy; the league math asks what
//! that is worth and knows nothing of basketball. This crate is what stands between them: the engine's
//! state as a `sport::Source`. A night's value is the engine's line for it (`State::priced_on`: the run
//! for that day, its minutes and share of the offense over his per-minute rates, sized for who the game
//! is against) weighted by the league and floored at 0, and its chance is the run's.
//!
//! Three things a league may pay for that the line doesn't hold: minutes, and a double-double and a
//! triple-double, which only a game can say and are priced as chances (`spread::tens`).

pub mod spread;

use chrono::NaiveDate;
use engine::contract::State;
use engine::model::{Line, LINE_KEYS};
use sport::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source, StatLine};

use spread::tens;

/// The weight on the minutes he plays.
pub const MINUTES: &str = "min";
/// The stats only a game can say, priced as chances from the line (`spread::tens`).
pub const GAME_ONLY: [&str; 2] = ["dd", "td"];

/// A league's scoring as the engine's line takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weights {
    line: Line,
    minutes: f64,
    dd: f64,
    td: f64,
    offset: f64,
}

impl Weights {
    pub fn of(scoring: &Scoring) -> Weights {
        let get = |stat: &str| scoring.weight(stat, None);
        let mut line = [0.0; LINE_KEYS.len()];
        for (w, stat) in line.iter_mut().zip(LINE_KEYS) {
            *w = get(stat);
        }
        Weights {
            line,
            minutes: get(MINUTES),
            dd: get("dd"),
            td: get("td"),
            offset: scoring.offset(0),
        }
    }

    /// A line's value: the weighted stats plus the weighted minutes (and the weighted chances of a
    /// double-double and a triple-double, and the constant, where the league has them), floored at 0
    /// (a player is never worth less than leaving him out).
    pub fn value(&self, line: &Line, minutes: f64) -> f64 {
        let mut v: f64 = line
            .iter()
            .zip(self.line.iter())
            .map(|(s, w)| s * w)
            .sum::<f64>()
            + minutes * self.minutes;
        if self.dd != 0.0 || self.td != 0.0 {
            let (dd, td) = tens(line);
            v += self.dd * dd + self.td * td;
        }
        if self.offset != 0.0 {
            v += self.offset;
        }
        v.max(0.0)
    }
}

/// An engine line by stat key, with the chances of a double-double and a triple-double.
pub fn stat_line(line: &Line) -> StatLine {
    let (dd, td) = tens(line);
    LINE_KEYS
        .iter()
        .copied()
        .zip(line.iter().copied())
        .chain([("dd", dd), ("td", td)])
        .collect()
}

/// The stats a basketball league's weight may be on.
pub fn stats() -> Vec<&'static str> {
    LINE_KEYS
        .into_iter()
        .chain([MINUTES])
        .chain(GAME_ONLY)
        .collect()
}

/// The engine's state as a `Source`.
pub struct Basketball<'a> {
    pub state: &'a State,
}

struct Priced<'a> {
    state: &'a State,
    weights: Weights,
}

impl Source for Basketball<'_> {
    fn known_from(&self) -> NaiveDate {
        self.state.as_of
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.state.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.state.nights.keys().map(String::as_str).collect()
    }

    fn stats(&self) -> Vec<&'static str> {
        stats()
    }

    fn pricer(&self, scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Priced {
            state: self.state,
            weights: Weights::of(scoring),
        })
    }

    fn pools(&self) -> Vec<Vec<StatLine>> {
        // one who plays no minutes when he plays is no one's measure
        let played = self.state.projections.values().filter(|p| p.minutes > 0.0);
        vec![played.map(|p| stat_line(&p.per_game)).collect()]
    }

    fn line_on(&self, player_id: i64, day: NaiveDate, _kind: usize) -> Option<NightLine> {
        self.state.projections.get(&player_id)?;
        let priced = self.state.priced_on(player_id, day)?;
        let mut line = stat_line(&priced.line);
        line.insert(MINUTES, priced.minutes);
        Some(NightLine {
            line,
            chance: priced.chance,
        })
    }
}

impl Pricer for Priced<'_> {
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        let p = self.state.projections.get(&player_id)?;
        self.state.rows.get(&player_id)?;
        Some(Projected {
            team: p.team.clone(),
            on: Box::new(move |day| {
                let priced = self
                    .state
                    .priced_on(player_id, day)
                    .expect("his row is there");
                ByKind::only(Night {
                    value: self.weights.value(&priced.line, priced.minutes),
                    chance: priced.chance,
                })
            }),
            per_game: self.weights.value(&p.per_game, p.minutes),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::model::{AST, BLK, PTS, REB, STL};

    fn line(pts: f64, reb: f64, ast: f64, stl: f64, blk: f64) -> Line {
        let mut l = [0.0; 12];
        l[PTS] = pts;
        l[REB] = reb;
        l[AST] = ast;
        l[STL] = stl;
        l[BLK] = blk;
        l
    }

    fn weights(of: &[(&str, f64)]) -> Weights {
        Weights::of(&Scoring::points(
            &of.iter().map(|(k, w)| (k.to_string(), *w)).collect(),
        ))
    }

    #[test]
    fn tens_reads_a_big_man_and_a_guard() {
        // Wemby's line over the games above: about three games in four a double-double
        let (dd, td) = tens(&line(29.0, 12.3, 3.4, 1.2, 3.1));
        assert!((dd - 0.741).abs() < 0.005, "{dd}");
        assert!(td < 0.01, "{td}");
        // a scoring guard with few rebounds: rarely
        let (dd, _) = tens(&line(27.0, 3.5, 4.5, 1.0, 0.3));
        assert!(dd < 0.05, "{dd}");
        // a triple-double machine
        let (dd, td) = tens(&line(25.1, 12.3, 9.9, 1.5, 0.8));
        assert!(dd > 0.8 && td > 0.35 && td < 0.45, "{dd} {td}");
        assert_eq!(tens(&[0.0; 12]), (0.0, 0.0));
    }

    #[test]
    fn a_line_is_worth_its_weighted_stats_and_never_less_than_nothing() {
        let big = line(20.0, 10.0, 0.0, 0.0, 0.0);
        assert_eq!(weights(&[("pts", 1.0)]).value(&big, 0.0), 20.0);
        assert_eq!(
            weights(&[("pts", 1.0), (MINUTES, 0.5)]).value(&big, 30.0),
            35.0
        );
        assert_eq!(weights(&[("pts", -1.0)]).value(&big, 0.0), 0.0);
        let bonus = weights(&[("dd", 5.0)]).value(&big, 0.0);
        assert!((bonus - 5.0 * tens(&big).0).abs() < 1e-12);
        // a stat the line doesn't hold counts for nothing
        assert_eq!(weights(&[("rush_yds", 1.0)]).value(&big, 0.0), 0.0);
    }

    #[test]
    fn a_stat_line_names_every_stat_but_the_minutes() {
        let named = stat_line(&line(20.0, 10.0, 0.0, 0.0, 0.0));
        assert_eq!(named["pts"], 20.0);
        assert!(named["dd"] > 0.0);
        let mut keys: Vec<&str> = named.keys().copied().chain([MINUTES]).collect();
        let mut all = stats();
        keys.sort();
        all.sort();
        assert_eq!(keys, all);
    }
}
