//! The scoreboard: what every idea is judged on, the same list for each.
//!
//! A weight that helps tonight can hurt a month out, and one that does nothing for the typical
//! miss can still pick better players, so an idea is held to all of it at once:
//!
//! - points, minutes, points at his real minutes and the chance to play, a night on its own
//!   morning, seven days ahead and twenty-eight;
//! - the same night again as the lineups lock, when the day's injury report is out. The two are
//!   different questions: a rule that leans on who is out can be right at the tip and too sure of
//!   itself in the morning;
//! - points and minutes a game and games played, over the rest of the season;
//! - the night's pickups and its close calls (`replay::picks`);
//! - and the morning's points once more for each group of players, to see who an idea is for. A
//!   group is something the facts say of a player, so both sides of a comparison have the same ones.

use std::collections::BTreeMap;

use crate::experiments::{Aim, Figure, GroupMark, Mark, When};
use crate::replay::report::{hold, stretch, Shown, Tally};
use crate::replay::{At, Run, Scored, Settings};

/// One model's replays, both of which the board is filled from.
#[derive(Clone, Debug, Default)]
pub struct Replayed {
    /// The mornings, on every distance and the rest of the season (`Replayed::settings`).
    pub morning: Run,
    /// Each night of them again as the lineups lock.
    pub tipoff: Run,
}

impl Replayed {
    /// What the two are run on.
    pub fn settings(weights: &BTreeMap<String, f64>) -> [Settings; 2] {
        let weights = weights.clone();
        [
            Settings { at: At::Morning, ahead: vec![0, 7, 28], rest: true, weights: weights.clone() },
            Settings { at: At::Evening, ahead: vec![0], rest: false, weights },
        ]
    }

    /// Every night, and what it is on the board.
    fn nights(&self) -> impl Iterator<Item = (When, &Scored)> {
        let morning = self.morning.nights.iter().filter_map(|night| {
            let when = match night.days_ahead {
                0 => When::Tonight,
                7 => When::Week,
                28 => When::Month,
                _ => return None,
            };
            Some((when, night))
        });
        morning.chain(self.tipoff.nights.iter().map(|night| (When::Tipoff, night)))
    }
}

/// How a figure is shown, and which way is better.
pub(crate) fn shown(figure: Figure) -> Shown {
    match figure {
        Figure::Points | Figure::Minutes | Figure::PointsAtHisMinutes | Figure::Games => Shown::Miss,
        Figure::Chance => Shown::Low,
        Figure::Pickups | Figure::CloseCalls => Shown::High,
    }
}

/// The figures an idea's values are picked on, each at every distance it is judged at.
fn figures(aim: Aim) -> &'static [Figure] {
    match aim {
        Aim::Points => &[Figure::Points],
        Aim::Minutes => &[Figure::Minutes],
        Aim::Chance => &[Figure::Chance, Figure::Games],
    }
}

/// A group of players, in the order the scorecard has them.
type GroupKey = (usize, &'static str, &'static str);

/// One run, added up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    figures: BTreeMap<(When, Figure), Tally>,
    groups: BTreeMap<GroupKey, Tally>,
}

impl Board {
    pub fn of(replayed: &Replayed) -> Board {
        let mut out = Board::default();
        for (when, night) in replayed.nights() {
            let (season, at, score) = (&night.season, stretch(night.as_of), &night.score);
            let mut add = |figure, n, sum| out.figures.entry((when, figure)).or_default().add(season, at, n, sum);
            add(Figure::Points, score.points.n, score.points.squared);
            add(Figure::Minutes, score.minutes.n, score.minutes.squared);
            let known = &score.points_at_his_minutes;
            add(Figure::PointsAtHisMinutes, known.n, known.squared);
            add(Figure::Chance, score.chance.n, score.chance.squared);
            if let Some(decided) = &night.decided {
                add(Figure::Pickups, decided.picks, decided.picked);
                add(Figure::CloseCalls, decided.calls, decided.right);
            }
            if when == When::Tonight {
                let averages = night.by_average.iter().map(|(key, points)| ("average_minutes", *key, points));
                // not by the minutes said: an idea moves players from one of those groups to the next
                let others = score.groups.iter().filter(|g| g.by != "minutes").map(|g| (g.by, g.key, &g.points));
                for (i, (by, key, points)) in averages.chain(others).enumerate() {
                    out.groups.entry((i, by, key)).or_default().add(season, at, points.n, points.squared);
                }
            }
        }
        for rest in &replayed.morning.rest {
            // the mornings of a season look ahead to the same games: one stretch, however many
            let mut add = |figure, miss: &crate::scorecard::Miss| {
                let tally = out.figures.entry((When::RestOfSeason, figure)).or_default();
                tally.add(&rest.season, 0, miss.n, miss.squared);
            };
            add(Figure::Points, &rest.points);
            add(Figure::Minutes, &rest.minutes);
            add(Figure::Games, &rest.games);
        }
        out
    }

    /// The seasons `keep` keeps.
    pub fn only(&self, keep: impl Fn(&str) -> bool) -> Board {
        Board {
            figures: self.figures.iter().map(|(key, tally)| (*key, tally.only(&keep))).collect(),
            groups: self.groups.iter().map(|(key, tally)| (*key, tally.only(&keep))).collect(),
        }
    }

    /// Other seasons, beside these.
    pub fn extend(&mut self, other: Board) {
        for (key, tally) in other.figures {
            self.figures.entry(key).or_default().extend(tally);
        }
        for (key, tally) in other.groups {
            self.groups.entry(key).or_default().extend(tally);
        }
    }

    /// How much better `idea` does at what it aims for: its gains at every distance, evenly.
    pub fn gain(&self, idea: &Board, aim: Aim) -> f64 {
        let gains: Vec<f64> = self
            .figures
            .iter()
            .filter(|((_, figure), _)| figures(aim).contains(figure))
            .filter_map(|(key, tally)| Some(shown(key.1).gain(tally.mean()?, idea.figures.get(key)?.mean()?)))
            .collect();
        gains.iter().sum::<f64>() / gains.len().max(1) as f64
    }

    /// The whole board, an idea held to this run.
    pub fn marks(&self, idea: &Board) -> Vec<Mark> {
        self.figures
            .iter()
            .filter_map(|(&(when, figure), tally)| {
                let held = hold(tally, idea.figures.get(&(when, figure))?, shown(figure))?;
                Some(Mark { when, figure, held, reads: held.reads(shown(figure)) })
            })
            .collect()
    }

    pub fn groups(&self, idea: &Board) -> Vec<GroupMark> {
        self.groups
            .iter()
            .filter_map(|(key, tally)| {
                let held = hold(tally, idea.groups.get(key)?, Shown::Miss)?;
                Some(GroupMark { by: key.1.into(), key: key.2.into(), held, reads: held.reads(Shown::Miss) })
            })
            .collect()
    }
}
