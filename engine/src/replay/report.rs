//! What a replay came to, and whether another is better.
//!
//! Two runs over the same nights are compared night by night. Both priced the same players for the
//! same games, so what luck did to a night it did to both, and the difference is steadier by far
//! than either miss. Its noise is read off the nights themselves: how much the difference of one
//! night strays from the next one's. A change under twice its noise is not one.
//!
//! The measure is the squared miss, not the plain one. A box score is lopsided (many quiet nights,
//! a few huge ones), so a line that leans low wins on the plain miss for leaning low.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::replay::Scored;
use crate::scorecard::{Miss, Odds};

/// The sums of a night a comparison reads, from this run or from a file an earlier one wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Night {
    pub season: String,
    pub as_of: NaiveDate,
    pub days_ahead: i64,
    pub score: Sums,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sums {
    pub points: Miss,
    pub minutes: Miss,
    pub points_at_his_minutes: Miss,
    pub chance: Odds,
}

impl From<&Scored> for Night {
    fn from(s: &Scored) -> Night {
        Night {
            season: s.season.clone(),
            as_of: s.as_of,
            days_ahead: s.days_ahead,
            score: Sums {
                points: s.score.points,
                minutes: s.score.minutes,
                points_at_his_minutes: s.score.points_at_his_minutes,
                chance: s.score.chance,
            },
        }
    }
}

/// The four things a run is judged on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Points,
    Minutes,
    PointsAtHisMinutes,
    Chance,
}

pub const MEASURES: [Measure; 4] = [Measure::Points, Measure::Minutes, Measure::PointsAtHisMinutes, Measure::Chance];

impl Measure {
    pub fn name(self) -> &'static str {
        match self {
            Measure::Points => "points",
            Measure::Minutes => "minutes",
            Measure::PointsAtHisMinutes => "points at his real minutes",
            Measure::Chance => "chance to play",
        }
    }

    /// (how many were judged, their squared misses summed)
    fn squares(self, sums: &Sums) -> (usize, f64) {
        match self {
            Measure::Points => (sums.points.n, sums.points.squared),
            Measure::Minutes => (sums.minutes.n, sums.minutes.squared),
            Measure::PointsAtHisMinutes => (sums.points_at_his_minutes.n, sums.points_at_his_minutes.squared),
            Measure::Chance => (sums.chance.n, sums.chance.squared),
        }
    }

    /// How a run reads: the typical miss for a line, Brier's score for a chance.
    pub fn read(self, sums: &Sums) -> f64 {
        let (n, squared) = self.squares(sums);
        let mean = squared / n.max(1) as f64;
        if self == Measure::Chance {
            mean
        } else {
            mean.sqrt()
        }
    }
}

fn add_miss(to: &mut Miss, m: &Miss) {
    to.n += m.n;
    to.said += m.said;
    to.had += m.had;
    to.off += m.off;
    to.squared += m.squared;
}

/// The nights added up.
pub fn total<'a>(nights: impl IntoIterator<Item = &'a Night>) -> Sums {
    let mut out = Sums::default();
    for night in nights {
        add_miss(&mut out.points, &night.score.points);
        add_miss(&mut out.minutes, &night.score.minutes);
        add_miss(&mut out.points_at_his_minutes, &night.score.points_at_his_minutes);
        out.chance.n += night.score.chance.n;
        out.chance.said += night.score.chance.said;
        out.chance.played += night.score.chance.played;
        out.chance.squared += night.score.chance.squared;
    }
    out
}

/// A run's nights by how many days ahead of them it was priced. Tonight's and a month out are two
/// questions, and an idea can help the one and hurt the other: each is read and compared alone.
pub fn by_days_ahead(nights: &[Night]) -> BTreeMap<i64, Vec<Night>> {
    let mut out: BTreeMap<i64, Vec<Night>> = BTreeMap::new();
    for night in nights {
        out.entry(night.days_ahead).or_default().push(night.clone());
    }
    out
}

/// One measure of an idea against the run it is held to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Compared {
    /// How the base and the idea read (`Measure::read`).
    pub base: f64,
    pub idea: f64,
    /// The change in the mean squared miss, as a share of the base's: below 0 is better.
    pub change: f64,
    /// How far luck alone moves that share: one standard error, over the nights.
    pub noise: f64,
    /// The seasons it is better in, of how many.
    pub better: usize,
    pub seasons: usize,
}

impl Compared {
    /// Told apart from luck: twice the noise or more.
    pub fn clear(&self) -> bool {
        self.change.abs() >= 2.0 * self.noise && self.change != 0.0
    }
}

/// The most two runs' counts may differ by, as a share, and still be of the same players.
const COUNTS_DIFFER: f64 = 0.01;

/// Hold an idea to a base, on the nights both scored. Refused when they are not the same nights:
/// a run is compared with one of the same seasons and days ahead.
///
/// The counts may differ by a hair: a player said to play no minutes has no points at his real
/// ones, and an evening knows a trade the morning did not. So each run's mean is over its own.
pub fn compare(base: &[Night], idea: &[Night], measure: Measure) -> Result<Compared, String> {
    let key = |n: &Night| (n.season.clone(), n.as_of, n.days_ahead);
    if base.len() != idea.len() || base.iter().zip(idea).any(|(a, b)| key(a) != key(b)) {
        return Err("the two runs did not score the same nights".into());
    }
    let (before, after) = (total(base), total(idea));
    let ((n, squared), (m, other)) = (measure.squares(&before), measure.squares(&after));
    if n == 0 || m == 0 || squared == 0.0 {
        return Err(format!("no night says anything of {}", measure.name()));
    }
    if n.abs_diff(m) as f64 > COUNTS_DIFFER * n as f64 {
        return Err(format!("one run judged {n} players on {} and the other {m}", measure.name()));
    }
    let (n, m) = (n as f64, m as f64);
    let (was, is) = (squared / n, other / m);
    // A mean over all the nights is moved by each one by what its players missed by beyond the
    // mean. How those moves stray from night to night is the noise of the difference.
    let strays: f64 = base
        .iter()
        .zip(idea)
        .map(|(a, b)| {
            let ((n_here, sq_here), (m_here, sq_there)) = (measure.squares(&a.score), measure.squares(&b.score));
            let moved = (sq_there - is * m_here as f64) / m - (sq_here - was * n_here as f64) / n;
            moved * moved
        })
        .sum();
    let nights = base.len() as f64;
    let noise = if nights > 1.0 { (strays * nights / (nights - 1.0)).sqrt() } else { f64::INFINITY };
    let mut seasons: Vec<&str> = base.iter().map(|night| night.season.as_str()).collect();
    seasons.dedup();
    let of =
        |nights: &[Night], season: &str| measure.read(&total(nights.iter().filter(|night| night.season == season)));
    Ok(Compared {
        base: measure.read(&before),
        idea: measure.read(&after),
        change: is / was - 1.0,
        noise: noise / was,
        better: seasons.iter().filter(|season| of(idea, season) < of(base, season)).count(),
        seasons: seasons.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn night(season: &str, day: u32, n: usize, squared: f64) -> Night {
        let miss = Miss { n, said: 10.0, had: 9.0, off: 4.0, squared };
        Night {
            season: season.into(),
            as_of: NaiveDate::from_ymd_opt(2025, 11, day).unwrap(),
            days_ahead: 0,
            score: Sums { points: miss, minutes: miss, ..Sums::default() },
        }
    }

    #[test]
    fn an_idea_is_held_to_the_same_nights() {
        let base = [night("a", 1, 10, 100.0), night("a", 2, 10, 300.0), night("b", 3, 20, 400.0)];
        let idea = [night("a", 1, 10, 90.0), night("a", 2, 10, 290.0), night("b", 3, 20, 380.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        // 40 of 800 squared points gone, one a player on every night: nothing strays from it
        assert!((found.change + 0.05).abs() < 1e-12 && found.noise.abs() < 1e-12 && found.clear());
        assert_eq!((found.better, found.seasons), (2, 2));
        assert!((found.base - 20f64.sqrt()).abs() < 1e-12 && (found.idea - 19f64.sqrt()).abs() < 1e-12);
        // the same nights in another order, one fewer, or other players: not a comparison
        assert!(compare(&base, &idea[..2], Measure::Points).is_err());
        assert!(compare(&base, &[idea[1].clone(), idea[0].clone(), idea[2].clone()], Measure::Points).is_err());
        assert!(compare(&base, &[idea[0].clone(), idea[1].clone(), night("b", 3, 19, 380.0)], Measure::Points).is_err());
        assert!(compare(&[], &[], Measure::Points).is_err());
        assert!(compare(&base, &idea, Measure::Chance).is_err(), "no chance was judged");
    }

    #[test]
    fn each_distance_is_compared_alone() {
        let run = |tonight: f64, month: f64| {
            let far = |day| Night { days_ahead: 28, ..night("a", day, 10, month) };
            vec![night("a", 1, 10, tonight), far(1), night("a", 2, 10, tonight), far(2)]
        };
        let (base, idea) = (by_days_ahead(&run(100.0, 100.0)), by_days_ahead(&run(90.0, 110.0)));
        assert_eq!(idea.keys().copied().collect::<Vec<_>>(), [0, 28]);
        let change = |days: i64| compare(&base[&days], &idea[&days], Measure::Points).unwrap().change;
        assert!((change(0) + 0.1).abs() < 1e-12 && (change(28) - 0.1).abs() < 1e-12);
    }

    #[test]
    fn a_change_that_comes_and_goes_is_luck() {
        let base = [night("a", 1, 10, 100.0), night("a", 2, 10, 100.0), night("a", 3, 10, 100.0)];
        let idea = [night("a", 1, 10, 60.0), night("a", 2, 10, 135.0), night("a", 3, 10, 95.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        assert!(found.change < 0.0 && !found.clear(), "{found:?}");
        let same = compare(&base, &base, Measure::Points).unwrap();
        assert!(same.change == 0.0 && !same.clear());
    }

    #[test]
    fn a_player_one_run_could_not_judge_does_not_decide_it() {
        // 200 players a night and the same mean miss, but one more is judged on the first
        let base = [night("a", 1, 200, 400.0), night("a", 2, 200, 420.0)];
        let idea = [night("a", 1, 201, 402.0), night("a", 2, 200, 420.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        assert!(found.change.abs() < 1e-3, "{found:?}");
    }

    #[test]
    fn a_run_is_read_back_from_its_file() {
        let line = r#"{"season":"2025-26","as_of":"2025-11-01","game_date":"2025-11-01","days_ahead":0,"players":3,
            "played":2,"score":{"points":{"n":2,"said":1.0,"had":2.0,"off":1.0,"squared":0.5},
            "minutes":{"n":2,"said":1.0,"had":2.0,"off":1.0,"squared":0.5},
            "points_at_his_minutes":{"n":2,"said":1.0,"had":2.0,"off":1.0,"squared":0.5},"stats":{},
            "chance":{"n":3,"said":2.5,"played":2,"squared":0.3},"chance_bins":[],"groups":[]}}"#;
        let night: Night = serde_json::from_str(line).unwrap();
        assert_eq!((night.score.chance.played, night.score.points.n), (2, 2));
        assert!((Measure::Chance.read(&night.score) - 0.1).abs() < 1e-12);
    }
}
