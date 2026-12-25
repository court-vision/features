//! What a replay came to, and whether another is better.
//!
//! Two runs over the same nights are compared on the difference. Both priced the same players for
//! the same games, so what luck did to a night it did to both, and the difference is steadier by
//! far than either miss. Its noise is read off the seasons themselves: how much the difference of
//! one stretch of `STRETCH` days strays from the next one's. Stretches, not nights, because a miss
//! lasts: a player read wrong tonight is read wrong for the weeks that follow.
//!
//! The measure is the squared miss, not the plain one. A box score is lopsided (many quiet nights,
//! a few huge ones), so a line that leans low wins on the plain miss for leaning low.
//!
//! `replay::board` puts every idea through the same list of these.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use schemars::JsonSchema;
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

    /// The typical miss for a line, Brier's score for a chance.
    pub fn shown(self) -> Shown {
        if self == Measure::Chance {
            Shown::Low
        } else {
            Shown::Miss
        }
    }

    /// How a run reads.
    pub fn read(self, sums: &Sums) -> f64 {
        let (n, squared) = self.squares(sums);
        self.shown().read(squared / n.max(1) as f64)
    }

    /// The nights' squared misses, by stretch.
    pub fn tally(self, nights: &[Night]) -> Tally {
        let mut out = Tally::default();
        for night in nights {
            let (n, squared) = self.squares(&night.score);
            out.add(&night.season, stretch(night.as_of), n, squared);
        }
        out
    }
}

/// The stretch a morning falls in.
pub fn stretch(as_of: NaiveDate) -> i64 {
    i64::from(as_of.num_days_from_ce()).div_euclid(STRETCH)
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

/// The days whose nights are read as one when the noise is: a month of a season.
pub const STRETCH: i64 = 28;

/// Something counted over a run, by season and stretch: how many there were, and what they came to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally(BTreeMap<(String, i64), (f64, f64)>);

impl Tally {
    pub fn add(&mut self, season: &str, stretch: i64, n: usize, sum: f64) {
        if n > 0 {
            let at = self.0.entry((season.to_string(), stretch)).or_default();
            at.0 += n as f64;
            at.1 += sum;
        }
    }

    pub fn seasons(&self) -> BTreeSet<&str> {
        self.0.keys().map(|(season, _)| season.as_str()).collect()
    }

    /// One season of it, or all but one.
    pub fn only(&self, keep: impl Fn(&str) -> bool) -> Tally {
        Tally(self.0.iter().filter(|((season, _), _)| keep(season)).map(|(k, v)| (k.clone(), *v)).collect())
    }

    pub fn extend(&mut self, other: Tally) {
        self.0.extend(other.0);
    }

    fn whole(&self) -> (f64, f64) {
        self.0.values().fold((0.0, 0.0), |(n, sum), (m, more)| (n + m, sum + more))
    }

    /// `None`: nothing was counted.
    pub fn mean(&self) -> Option<f64> {
        let (n, sum) = self.whole();
        (n > 0.0).then(|| sum / n)
    }
}

/// How a tally's mean is shown, and which way is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The typical miss, out of squared ones: lower is better.
    Miss,
    /// Lower is better.
    Low,
    /// Higher is better.
    High,
}

impl Shown {
    pub fn read(self, mean: f64) -> f64 {
        if self == Shown::Miss {
            mean.sqrt()
        } else {
            mean
        }
    }

    /// The smallest share worth telling. Brier's score is a squared miss as it stands, so the same
    /// change is twice the share of it.
    pub(crate) fn matters(self) -> f64 {
        if self == Shown::Low {
            2.0 * MATTERS
        } else {
            MATTERS
        }
    }

    /// How much better `idea` is than `base`, as a share of the base as shown: below 0 is worse.
    pub fn gain(self, base: f64, idea: f64) -> f64 {
        // points a pickup go under 0 on weights that take some away: up is still better
        let change = (self.read(idea) / self.read(base) - 1.0) * self.read(base).signum();
        if self == Shown::High {
            change
        } else {
            -change
        }
    }
}

/// One measure of an idea against the run it is held to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "HeldTo")]
pub struct Compared {
    /// How the base and the idea read.
    pub base: f64,
    pub idea: f64,
    /// How much better the idea reads, as a share of the base: below 0 is worse.
    pub gain: f64,
    /// How far luck alone moves that share: one standard error.
    pub noise: f64,
    /// The seasons it is better in.
    pub better: usize,
    /// The seasons it is worse in. In one where it changes nothing it is neither.
    pub worse: usize,
    /// How many seasons both were scored on.
    pub seasons: usize,
}

/// What a comparison comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "BoardReads")]
pub enum Reads {
    Better,
    /// More than luck usually does, and not enough to act on: one in twenty of these is luck.
    MaybeBetter,
    Same,
    MaybeWorse,
    Worse,
}

/// The noise a change must stand clear of to be told from luck. Three times, not the usual two:
/// a board is some twenty comparisons, and many ideas go through it.
pub const CLEAR: f64 = 3.0;
/// And the one it must stand clear of to be more than luck usually does.
pub const MAYBE: f64 = 2.0;
/// A typical miss that changes by a smaller share than this has not changed, however sure it is:
/// nobody would see it in a price.
pub const MATTERS: f64 = 0.0005;

impl Compared {
    /// The seasons it went the same way in: three in four of them, or a few carried it.
    fn seasons_agree(&self) -> bool {
        let same_way = if self.gain > 0.0 { self.better } else { self.worse };
        4 * same_way >= 3 * self.seasons
    }

    pub fn reads(&self, shown: Shown) -> Reads {
        let size = self.gain.abs();
        let (clear, maybe) = (size >= CLEAR * self.noise && self.seasons_agree(), size >= MAYBE * self.noise);
        match (size >= shown.matters(), clear, maybe, self.gain > 0.0) {
            (true, true, _, true) => Reads::Better,
            (true, true, _, false) => Reads::Worse,
            (true, false, true, true) => Reads::MaybeBetter,
            (true, false, true, false) => Reads::MaybeWorse,
            _ => Reads::Same,
        }
    }
}

/// Hold one tally to another of the same nights. `None`: there is nothing to compare, or they are
/// not of the same stretches.
///
/// The counts may differ by a hair (`compare`), so each mean is over its own.
pub fn hold(base: &Tally, idea: &Tally, shown: Shown) -> Option<Compared> {
    let ((n, _), (m, _)) = (base.whole(), idea.whole());
    let (was, is) = (base.mean()?, idea.mean()?);
    if was == 0.0 || !base.0.keys().eq(idea.0.keys()) {
        return None;
    }
    // A mean over all the stretches is moved by each one by what it holds beyond the mean. How
    // those moves stray from one stretch to the next is the noise of the difference.
    let strays: f64 = base
        .0
        .values()
        .zip(idea.0.values())
        .map(|((n_here, was_here), (m_here, is_here))| {
            let moved = (is_here - is * m_here) / m - (was_here - was * n_here) / n;
            moved * moved
        })
        .sum();
    let stretches = base.0.len() as f64;
    let noise =
        if stretches > 1.0 { (strays * stretches / (stretches - 1.0)).sqrt() / was.abs() } else { f64::INFINITY };
    let seasons = base.seasons();
    let gains: Vec<f64> = seasons
        .iter()
        .filter_map(|season| {
            let of = |tally: &Tally| tally.only(|s| s == *season).mean();
            Some(shown.gain(of(base)?, of(idea)?))
        })
        .collect();
    Some(Compared {
        base: shown.read(was),
        idea: shown.read(is),
        gain: shown.gain(was, is),
        // a root moves by half the share its square does
        noise: if shown == Shown::Miss { noise / 2.0 } else { noise },
        better: gains.iter().filter(|gain| **gain > 0.0).count(),
        worse: gains.iter().filter(|gain| **gain < 0.0).count(),
        seasons: seasons.len(),
    })
}

/// The most two runs' counts may differ by, as a share, and still be of the same players.
const COUNTS_DIFFER: f64 = 0.01;

/// Hold an idea to a base, on the nights both scored. Refused when they are not the same nights:
/// a run is compared with one of the same seasons and days ahead.
///
/// The counts may differ by a hair: an evening knows a trade the morning did not.
pub fn compare(base: &[Night], idea: &[Night], measure: Measure) -> Result<Compared, String> {
    let key = |n: &Night| (n.season.clone(), n.as_of, n.days_ahead);
    if base.len() != idea.len() || base.iter().zip(idea).any(|(a, b)| key(a) != key(b)) {
        return Err("the two runs did not score the same nights".into());
    }
    let (was, is) = (measure.tally(base), measure.tally(idea));
    let ((n, _), (m, _)) = (was.whole(), is.whole());
    if (n - m).abs() > COUNTS_DIFFER * n {
        return Err(format!("one run judged {n} players on {} and the other {m}", measure.name()));
    }
    hold(&was, &is, measure.shown()).ok_or_else(|| format!("no night says anything of {}", measure.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `month`-th stretch of a season, one night of it.
    fn night(season: &str, month: i64, n: usize, squared: f64) -> Night {
        let miss = Miss { n, said: 10.0, had: 9.0, off: 4.0, squared };
        Night {
            season: season.into(),
            as_of: NaiveDate::from_ymd_opt(2025, 11, 1).unwrap() + chrono::Duration::days(STRETCH * month),
            days_ahead: 0,
            score: Sums { points: miss, minutes: miss, ..Sums::default() },
        }
    }

    #[test]
    fn an_idea_is_held_to_the_same_nights() {
        let base = [night("a", 1, 10, 100.0), night("a", 2, 10, 300.0), night("b", 3, 20, 400.0)];
        let idea = [night("a", 1, 10, 90.0), night("a", 2, 10, 290.0), night("b", 3, 20, 380.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        // 40 of 800 squared points gone, one a player in every stretch: nothing strays from it
        assert!((found.gain - (1.0 - 0.95f64.sqrt())).abs() < 1e-12 && found.noise.abs() < 1e-12);
        assert_eq!((found.better, found.seasons, found.reads(Shown::Miss)), (2, 2, Reads::Better));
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
            let far = |at| Night { days_ahead: 28, ..night("a", at, 10, month) };
            vec![night("a", 1, 10, tonight), far(1), night("a", 2, 10, tonight), far(2)]
        };
        let (base, idea) = (by_days_ahead(&run(100.0, 100.0)), by_days_ahead(&run(81.0, 121.0)));
        assert_eq!(idea.keys().copied().collect::<Vec<_>>(), [0, 28]);
        let gain = |days: i64| compare(&base[&days], &idea[&days], Measure::Points).unwrap().gain;
        assert!((gain(0) - 0.1).abs() < 1e-12 && (gain(28) + 0.1).abs() < 1e-12);
    }

    #[test]
    fn a_change_that_comes_and_goes_is_luck() {
        let base = [night("a", 1, 10, 100.0), night("a", 2, 10, 100.0), night("a", 3, 10, 100.0)];
        let idea = [night("a", 1, 10, 60.0), night("a", 2, 10, 135.0), night("a", 3, 10, 95.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        assert!(found.gain > 0.0 && found.reads(Shown::Miss) == Reads::Same, "{found:?}");
        assert_eq!(compare(&base, &base, Measure::Points).unwrap().reads(Shown::Miss), Reads::Same);
        // the nights of one stretch say nothing of how a stretch strays
        let alone = compare(&base[..1], &idea[..1], Measure::Points).unwrap();
        assert!(alone.noise.is_infinite() && alone.reads(Shown::Miss) == Reads::Same);
    }

    #[test]
    fn it_takes_three_times_the_noise_three_seasons_in_four_and_a_change_worth_having() {
        let found = |gain: f64, noise: f64, better: usize| Compared {
            base: 1.0,
            idea: 1.0,
            gain,
            noise,
            better,
            worse: 8 - better,
            seasons: 8,
        };
        assert_eq!(found(0.03, 0.01, 6).reads(Shown::Miss), Reads::Better);
        assert_eq!(found(0.03, 0.01, 5).reads(Shown::Miss), Reads::MaybeBetter, "two seasons carried it");
        assert_eq!(found(0.029, 0.01, 8).reads(Shown::Miss), Reads::MaybeBetter);
        assert_eq!(found(0.019, 0.01, 8).reads(Shown::Miss), Reads::Same);
        assert_eq!(found(-0.03, 0.01, 2).reads(Shown::Miss), Reads::Worse);
        assert_eq!(found(-0.03, 0.01, 3).reads(Shown::Miss), Reads::MaybeWorse);
        assert_eq!(found(-0.0004, 0.00001, 0).reads(Shown::Miss), Reads::Same, "sure, and nothing");
        assert_eq!(found(-0.0008, 0.00001, 0).reads(Shown::Miss), Reads::Worse);
        // six seasons it changed nothing in are not six it was worse in
        let few = Compared { worse: 2, ..found(-0.03, 0.01, 0) };
        assert_eq!(few.reads(Shown::Miss), Reads::MaybeWorse);
        assert_eq!(found(-0.0008, 0.00001, 0).reads(Shown::Low), Reads::Same, "a squared miss moves twice as far");
    }

    #[test]
    fn higher_is_better_where_it_is() {
        let tally = |first: f64, second: f64| {
            let mut out = Tally::default();
            out.add("a", 1, 10, first);
            out.add("b", 2, 10, second);
            out
        };
        let (base, idea) = (tally(200.0, 200.0), tally(220.0, 220.0));
        let high = hold(&base, &idea, Shown::High).unwrap();
        assert!((high.base, high.idea, high.better) == (20.0, 22.0, 2) && (high.gain - 0.1).abs() < 1e-12);
        let low = hold(&base, &idea, Shown::Low).unwrap();
        assert!((low.gain + 0.1).abs() < 1e-12 && low.better == 0);
        // from 30 lost a pickup to 20 lost is a third better, with some noise and none of it negative
        let lost = hold(&tally(-280.0, -320.0), &tally(-205.0, -195.0), Shown::High).unwrap();
        assert!((lost.gain - 1.0 / 3.0).abs() < 1e-12 && lost.better == 2 && lost.noise > 0.0, "{lost:?}");
        // other stretches are another run
        let mut other = tally(200.0, 200.0);
        other.add("b", 3, 1, 20.0);
        assert!(hold(&base, &other, Shown::High).is_none());
    }

    #[test]
    fn a_player_one_run_could_not_judge_does_not_decide_it() {
        // 200 players a night and the same mean miss, but one more is judged on the first
        let base = [night("a", 1, 200, 400.0), night("a", 2, 200, 420.0)];
        let idea = [night("a", 1, 201, 402.0), night("a", 2, 200, 420.0)];
        let found = compare(&base, &idea, Measure::Points).unwrap();
        assert!(found.gain.abs() < 1e-3, "{found:?}");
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
