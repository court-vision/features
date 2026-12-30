//! What a line is worth under a league's scoring.
//!
//! Most of it is each stat times its weight. A league may also pay for what a line can't hold: a game of
//! 100 yards, or how few points a defense allows. Those come as the chance of each, by what is
//! expected of it.

use sport::normal;
use sport::{Scoring, StatLine};

use crate::coefficients::Coefficients;
use crate::stats::*;

/// A game of so many yards.
pub const LONG_GAMES: [(&str, usize, f64); 6] = [
    ("pass_300", PASS_YDS, 300.0),
    ("pass_400", PASS_YDS, 400.0),
    ("rush_100", RUSH_YDS, 100.0),
    ("rush_200", RUSH_YDS, 200.0),
    ("rec_100", REC_YDS, 100.0),
    ("rec_200", REC_YDS, 200.0),
];
/// The points a defense allows, each step up to and with its number.
const POINTS_STEPS: [(&str, f64); 9] = [
    ("pa_0", 0.0),
    ("pa_1_6", 6.0),
    ("pa_7_13", 13.0),
    ("pa_14_17", 17.0),
    ("pa_18_21", 21.0),
    ("pa_22_27", 27.0),
    ("pa_28_34", 34.0),
    ("pa_35_45", 45.0),
    ("pa_46", f64::INFINITY),
];
const YARDS_STEPS: [(&str, f64); 9] = [
    ("ya_0_99", 99.0),
    ("ya_100_199", 199.0),
    ("ya_200_299", 299.0),
    ("ya_300_349", 349.0),
    ("ya_350_399", 399.0),
    ("ya_400_449", 449.0),
    ("ya_450_499", 499.0),
    ("ya_500_549", 549.0),
    ("ya_550", f64::INFINITY),
];

/// Every key a football league's weight may be on.
pub fn stats() -> Vec<&'static str> {
    KEYS.into_iter()
        .chain(LONG_GAMES.map(|(key, ..)| key))
        .chain(POINTS_STEPS.map(|(key, _)| key))
        .chain(YARDS_STEPS.map(|(key, _)| key))
        .collect()
}

/// The chance that a game's yards reach `at` when `expected` are: it goes by how near the one is to the other.
fn reaches(expected: f64, at: f64, by: &[f64; 2]) -> f64 {
    if expected <= 0.05 * at {
        return 0.0;
    }
    1.0 / (1.0 + (-by[0] - by[1] * (expected / at).ln()).exp())
}

/// The chance of each step for a count that lands `off` from `expected`, whole numbers up to each step's end.
fn steps<const K: usize>(ends: &[(&'static str, f64); K], expected: f64, off: f64) -> [(&'static str, f64); K] {
    let mut under = 0.0;
    ends.map(|(key, end)| {
        let up_to = if end.is_finite() { normal::phi((end + 0.5 - expected) / off.max(1e-9)) } else { 1.0 };
        let chance = up_to - under;
        under = up_to;
        (key, chance)
    })
}

/// The things a league may pay for that aren't in the line, each as its chance.
fn beside(position: Position, line: &Line, c: &Coefficients) -> Vec<(&'static str, f64)> {
    match position {
        Position::K => Vec::new(),
        Position::Dst => steps(&POINTS_STEPS, line[PTS_ALLOWED], c.defending.points_off)
            .into_iter()
            .chain(steps(&YARDS_STEPS, line[YDS_ALLOWED], c.defending.yards_off))
            .collect(),
        _ => LONG_GAMES
            .into_iter()
            .filter_map(|(key, stat, at)| Some((key, reaches(line[stat], at, c.long_games.get(key)?))))
            .collect(),
    }
}

/// A league's weights as a line takes them, for one position.
#[derive(Clone, Debug, PartialEq)]
pub struct Weights {
    position: Position,
    line: Line,
    beside: Vec<(&'static str, f64)>,
    offset: f64,
}

impl Weights {
    pub fn of(scoring: &Scoring, position: Position) -> Weights {
        let get = |stat: &str| scoring.weight(stat, Some(position.name()));
        Weights {
            position,
            line: KEYS.map(get),
            beside: stats().into_iter().skip(N).map(|key| (key, get(key))).filter(|(_, w)| *w != 0.0).collect(),
            offset: scoring.offset(0),
        }
    }

    /// What the line is worth, never less than nothing: nobody has to start a player.
    pub fn value(&self, line: &Line, c: &Coefficients) -> f64 {
        let mut v: f64 = line.iter().zip(&self.line).map(|(n, w)| n * w).sum::<f64>() + self.offset;
        if !self.beside.is_empty() {
            for (key, chance) in beside(self.position, line, c) {
                v += self.beside.iter().find(|(k, _)| *k == key).map_or(0.0, |(_, w)| w * chance);
            }
        }
        v.max(0.0)
    }
}

/// The line by stat key, with the chances beside it. What is nothing is left out.
pub fn stat_line(position: Position, line: &Line, c: &Coefficients) -> StatLine {
    KEYS.into_iter().zip(line.iter().copied()).chain(beside(position, line, c)).filter(|(_, n)| *n != 0.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coefficients() -> Coefficients {
        let mut c = Coefficients::default();
        (c.defending.points_off, c.defending.yards_off) = (9.5, 80.0);
        c.long_games.insert("rush_100".into(), [-0.2, 4.0]);
        c
    }

    #[test]
    fn a_defense_lands_on_one_step_or_another() {
        let mut line = [0.0; N];
        (line[PTS_ALLOWED], line[YDS_ALLOWED]) = (21.0, 330.0);
        let by_key = stat_line(Position::Dst, &line, &coefficients());
        let sum = |of: &str| by_key.iter().filter(|(k, _)| k.starts_with(of)).map(|(_, p)| p).sum::<f64>();
        assert!((sum("pa_") - 1.0).abs() < 1e-9 && (sum("ya_") - 1.0).abs() < 1e-9);
        assert!(by_key["pa_0"] > 0.005 && by_key["pa_0"] < 0.03, "{by_key:?}");
        // facing less, it does better
        let paid: Scoring = Scoring {
            position_weights: [("D/ST".into(), [("pa_7_13".into(), 3.0), ("pa_35_45".into(), -3.0)].into())].into(),
            ..Scoring::default()
        };
        let weights = Weights::of(&paid, Position::Dst);
        let mut easy = line;
        easy[PTS_ALLOWED] = 14.0;
        assert!(weights.value(&easy, &coefficients()) > weights.value(&line, &coefficients()));
    }

    #[test]
    fn a_hundred_yard_game_is_likelier_the_more_is_expected() {
        let c = coefficients();
        let chance = |yards: f64| {
            let mut line = [0.0; N];
            line[RUSH_YDS] = yards;
            stat_line(Position::Rb, &line, &c).get("rush_100").copied().unwrap_or(0.0)
        };
        assert_eq!(chance(0.0), 0.0);
        assert!(chance(20.0) < 0.02 && chance(60.0) > 0.05 && chance(100.0) > 0.35 && chance(100.0) < 0.55);
    }

    #[test]
    fn a_position_is_paid_its_own_weights_and_nobody_less_than_nothing() {
        let c = coefficients();
        let scoring = Scoring {
            weights: [("rec".to_string(), 1.0), ("pass_int".to_string(), -2.0)].into(),
            position_weights: [("TE".to_string(), [("rec".to_string(), 1.5)].into())].into(),
            offsets: Vec::new(),
        };
        let mut line = [0.0; N];
        line[REC] = 4.0;
        assert_eq!(Weights::of(&scoring, Position::Te).value(&line, &c), 6.0);
        assert_eq!(Weights::of(&scoring, Position::Wr).value(&line, &c), 4.0);
        (line[REC], line[PASS_INT]) = (0.0, 1.0);
        assert_eq!(Weights::of(&scoring, Position::Qb).value(&line, &c), 0.0);
    }

    #[test]
    fn it_names_every_key_a_league_may_pay_for_once() {
        let mut keys = stats();
        assert_eq!(keys.len(), 35 + 6 + 9 + 9);
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 59);
    }
}
