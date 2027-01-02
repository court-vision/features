//! A league's limits on what a matchup counts: the most of a stat a side may use (a baseball league's
//! starts), and the least of one it has to reach (its innings).
//!
//! **The most** ([`Limit`]) is ESPN's rule: a day that begins below the limit counts whole, even where it
//! goes over, and from the next day on nothing of it counts. Baseball's default points league allows 12
//! starts in a week. A start left out costs its pitcher's points, and relief is never limited, nor is
//! hitting.
//!
//! So a start is worth making only when it doesn't take the place of a better one later in the week, and
//! the day that reaches the limit is worth filling up. [`best_use`] finds what is best, day by day from the
//! last one back, by how many starts have been made so far. A start that may not happen (the chance he
//! pitches that day) uses one up only when it does. On each day the starts worth the most if they happen
//! come first. With starts that are all sure to happen the answer is the best there is; where some are more
//! likely than others it can miss it by a little.
//!
//! Every side is taken to use its starts this way, the opponent's too.
//!
//! A player who pitches and hits still has his bat when his start isn't made ([`StartDay`]), so his start is
//! worth what it adds to that.
//!
//! **The least** ([`Minimum`]) is a category league's: a side that ends a matchup short of it loses the
//! categories the request names, whatever it has in them. Where both sides end short, those are level.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::price::{ByKind, Night, Prices};
use crate::seat::seat;
use crate::Refused;

/// A pitcher whose night is a start by more than this share of it is there to start.
const MOSTLY: f64 = 0.5;
/// Two plans this close are as good as each other.
const EPS: f64 = 1e-9;

/// The most of a stat a side may use in a matchup, and what it has used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StatLimit")]
pub struct Limit {
    /// The stat, as a player's line names it: a pitcher's starts.
    pub stat: String,
    /// The day that begins with this many used, or more, counts none of it.
    pub most: f64,
    /// Used on the days before today (before the board's day, on a day's board).
    pub before: f64,
    /// Used today so far: a start does once its game has begun.
    #[serde(default)]
    pub today: f64,
}

/// Your side's limit in the matchup a day is in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LimitAhead {
    pub limit: Limit,
    /// The matchup's last day: what isn't used by then is lost.
    pub last_day: NaiveDate,
}

/// The least of a stat a side has to reach in a matchup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StatMinimum")]
pub struct Minimum {
    /// The stat, as a player's line names it: a pitcher's outs.
    pub stat: String,
    pub least: f64,
    /// What each side has so far: yours, the opponent's.
    pub so_far: [f64; 2],
    /// The categories a side that ends short of it loses.
    pub loses: Vec<String>,
}

impl Limit {
    pub fn check(&self, code: &str) -> Result<(), Refused> {
        if [self.most, self.before, self.today].iter().any(|x| !x.is_finite() || *x < 0.0) {
            return Err(Refused::new(code, "a limit and what is used of it are numbers from 0 up"));
        }
        Ok(())
    }

    /// What is used so far, today's with it.
    pub fn used(&self) -> f64 {
        self.before + self.today
    }

    /// Whether what happens today still counts.
    pub fn open_today(&self) -> bool {
        self.before < self.most
    }
}

impl Minimum {
    pub fn check(&self, code: &str) -> Result<(), Refused> {
        if [self.least, self.so_far[0], self.so_far[1]].iter().any(|x| !x.is_finite() || *x < 0.0) {
            return Err(Refused::new(code, "a minimum and what each side has of it are numbers from 0 up"));
        }
        Ok(())
    }
}

/// One start still to come.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    pub day: NaiveDate,
    /// What it is expected to add, at its chance.
    pub value: f64,
    /// The chance it happens.
    pub chance: f64,
    /// He is in the lineup of that day whatever comes, so it is made and uses one up.
    pub fixed: bool,
}

impl Start {
    /// What it adds if it happens.
    pub fn worth(&self) -> f64 {
        self.value / self.chance
    }
}

/// A player's night as a start: how much of it is one, and the chance it happens. A reliever's is none, and
/// one who starts now and then has a night that is partly one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub share: f64,
    pub chance: f64,
}

impl Part {
    /// From what his line has of the limited stat for a game, and the chance he plays.
    pub fn of(stat: Option<f64>, chance: f64) -> Part {
        let share = stat.unwrap_or(0.0).clamp(0.0, 1.0);
        Part { share, chance: (share * chance).clamp(0.0, 1.0) }
    }

    pub fn is_start(&self) -> bool {
        self.chance > 0.0
    }

    /// Whether he is there to start, not to relieve.
    pub fn mostly(&self) -> bool {
        self.is_start() && self.share > MOSTLY
    }

    /// What still counts of a night whose start does with the chance `made`.
    pub fn counted(&self, made: f64) -> f64 {
        1.0 - self.share + self.share * made
    }
}

/// A player's day with a start in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StartDay {
    pub part: Part,
    /// The other kind of player he could be that day, if he adds anything as one: a pitcher who hits too.
    pub instead: Option<(usize, Night)>,
}

impl StartDay {
    /// Who he is on the day when the start isn't made: the other kind, where that adds more than what the
    /// start leaves of a night expected to score `night`.
    pub fn otherwise(&self, night: f64) -> Option<(usize, Night)> {
        self.instead.filter(|(_, n)| n.expected() > (1.0 - self.part.share) * night)
    }

    /// What the start adds to such a night. Below 0 when he is worth more as the other kind.
    pub fn gain(&self, night: f64) -> f64 {
        self.otherwise(night).map_or(self.part.share * night, |(_, n)| night - n.expected())
    }
}

/// How a side's starts are best used.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    /// For each start, in the order given, the chance that it is made and counts, if it happens.
    pub made: Vec<f64>,
    /// What they are expected to add.
    pub value: f64,
}

/// The chance of each number of `chances` happening.
fn how_many(chances: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut out = vec![1.0];
    for p in chances {
        out.push(0.0);
        for n in (0..out.len()).rev() {
            let one_more = if n > 0 { out[n - 1] * p } else { 0.0 };
            out[n] = out[n] * (1.0 - p) + one_more;
        }
    }
    out
}

/// The best use of the starts still to come under a limit (see the module docstring). `starts` are today's
/// not begun yet, and those of the days after.
pub fn best_use(starts: &[Start], limit: &Limit, today: NaiveDate) -> Use {
    // the starts it takes from here to reach the limit: with that many made, a day after today counts none
    let left = (limit.most - limit.before - limit.today).max(0.0).ceil();
    let reached = |made: usize| made as f64 >= left;
    if limit.open_today() && starts.iter().all(|s| s.value >= 0.0) && starts.len() as f64 <= left {
        return Use { made: vec![1.0; starts.len()], value: crate::sum(starts.iter().map(|s| s.value)) };
    }

    let mut by_day: BTreeMap<NaiveDate, Vec<usize>> = BTreeMap::new();
    for (i, s) in starts.iter().enumerate() {
        by_day.entry(s.day).or_default().push(i);
    }
    for of_day in by_day.values_mut() {
        let first = |i: usize| (starts[i].fixed, starts[i].worth());
        of_day.sort_by(|&a, &b| first(b).0.cmp(&first(a).0).then(first(b).1.total_cmp(&first(a).1)));
    }

    // from the last day back: by the starts made before a day, what is left to gain and how many of the
    // day's to make
    let n = starts.len();
    let mut ahead = vec![0.0; n + 1];
    let mut plan: Vec<(&Vec<usize>, Vec<usize>)> = Vec::with_capacity(by_day.len());
    for (&day, of_day) in by_day.iter().rev() {
        let counts = |made: usize| if day <= today { limit.open_today() } else { !reached(made) };
        let chances: Vec<Vec<f64>> =
            (0..=of_day.len()).map(|k| how_many(of_day[..k].iter().map(|&i| starts[i].chance))).collect();
        let fixed = of_day.iter().filter(|&&i| starts[i].fixed).count();
        let mut gain = vec![0.0; n + 1];
        let mut take = vec![0; n + 1];
        for made in 0..=n {
            if !counts(made) {
                continue;
            }
            let mut best = f64::NEG_INFINITY;
            let mut value = 0.0;
            for (k, happen) in chances.iter().enumerate() {
                value += if k > 0 { starts[of_day[k - 1]].value } else { 0.0 };
                if k < fixed {
                    continue;
                }
                let later: f64 = happen.iter().enumerate().map(|(m, p)| p * ahead[(made + m).min(n)]).sum();
                // of two as good as each other, the one that makes more starts
                if value + later >= best - EPS {
                    best = best.max(value + later);
                    take[made] = k;
                }
            }
            gain[made] = best;
        }
        ahead = gain;
        plan.push((of_day, take));
    }

    // from today on: how likely each is to be made that way
    let mut made = vec![0.0; n];
    let mut so_far = vec![0.0; n + 1];
    so_far[0] = 1.0;
    for (of_day, take) in plan.iter().rev() {
        let mut next = vec![0.0; n + 1];
        for (before, &p) in so_far.iter().enumerate().filter(|(_, p)| **p > 0.0) {
            let taken = &of_day[..take[before]];
            for &i in taken {
                made[i] += p;
            }
            for (m, q) in how_many(taken.iter().map(|&i| starts[i].chance)).iter().enumerate() {
                next[(before + m).min(n)] += p * q;
            }
        }
        so_far = next;
    }
    Use { made, value: ahead[0] }
}

/// Which of one day's starts there is room for together, those worth the most first. Each comes with the
/// slots its pitcher could make it in, and `room` is how many of each slot are open.
pub(crate) fn with_room(starts: &[(Start, BTreeSet<i64>)], room: &BTreeMap<i64, i64>) -> Vec<bool> {
    let seats: Vec<i64> = room.iter().flat_map(|(&slot, &n)| vec![slot; n.max(0) as usize]).collect();
    let fits: Vec<Vec<usize>> =
        starts.iter().map(|(_, slots)| (0..seats.len()).filter(|&j| slots.contains(&seats[j])).collect()).collect();
    let mut order: Vec<usize> = (0..starts.len()).collect();
    // by the chance they happen too: a spot is taken whether his start is made or not
    order.sort_by(|&a, &b| starts[b].0.value.total_cmp(&starts[a].0.value));
    let mut owner = vec![None; seats.len()];
    let mut out = vec![false; starts.len()];
    for i in order {
        out[i] = seat(i, &fits, &mut owner, &mut vec![false; seats.len()]);
    }
    out
}

/// A player's starts from `from` to `last`, as his sport's model has them, each with the kind of slot it counts
/// in. One that would cost his side points he sits out, and one worth more as a hitter that day hits.
pub fn starts_of(
    prices: &Prices,
    id: Option<i64>,
    stat: &str,
    from: NaiveDate,
    last: NaiveDate,
) -> Vec<(usize, Start)> {
    let Some((id, x)) = id.zip(prices.player(id)) else { return Vec::new() };
    let nights = x.team.as_deref().map_or(&[][..], |team| prices.source.team_nights(team));
    let mut out = Vec::new();
    for &day in nights.iter().filter(|&&d| (from..=last).contains(&d)) {
        let nights = (x.on)(day);
        let Some((kind, night)) = nights.best().filter(|(_, night)| night.value >= 0.0) else { continue };
        if let Some(start) = start_on(prices, id, stat, day, &nights, kind) {
            let value = start.gain(night.expected());
            out.push((kind, Start { day, value, chance: start.part.chance, fixed: false }));
        }
    }
    out
}

/// The start in what a player does on a day in the slots of a kind; None when it has none.
pub fn start_on(
    prices: &Prices,
    id: i64,
    stat: &str,
    day: NaiveDate,
    nights: &ByKind,
    kind: usize,
) -> Option<StartDay> {
    let line = prices.source.line_on(id, day, kind)?;
    let part = Part::of(line.line.get(stat).copied(), line.chance);
    let instead = nights.kinds().find(|(k, night)| *k != kind && night.expected() > 0.0);
    part.is_start().then_some(StartDay { part, instead })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(day: u64) -> NaiveDate {
        "2027-05-03".parse::<NaiveDate>().unwrap() + chrono::Days::new(day)
    }

    fn sure(day: u64, value: f64) -> Start {
        Start { day: on(day), value, chance: 1.0, fixed: false }
    }

    fn limit(most: f64, before: f64, today: f64) -> Limit {
        Limit { stat: "gs".into(), most, before, today }
    }

    /// Every way to use the starts, each made or not whatever the others do.
    fn every_way(starts: &[Start], limit: &Limit) -> f64 {
        let days: Vec<NaiveDate> = (0..14).map(on).collect();
        (0..1u32 << starts.len())
            .map(|made| {
                let (mut used, mut value) = (limit.before, 0.0);
                for &day in &days {
                    let of_day: Vec<&Start> = (0..starts.len())
                        .filter(|i| made >> i & 1 == 1 && starts[*i].day == day)
                        .map(|i| &starts[i])
                        .collect();
                    if used < limit.most {
                        value += of_day.iter().map(|s| s.value).sum::<f64>();
                    }
                    used += of_day.len() as f64 + if day == on(0) { limit.today } else { 0.0 };
                }
                value
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn with_starts_to_spare_every_one_is_made() {
        let starts = [sure(0, 10.0), sure(1, 3.0), sure(2, 0.0)];
        let all = best_use(&starts, &limit(12.0, 4.0, 1.0), on(0));
        assert_eq!((all.made, all.value), (vec![1.0; 3], 13.0));
    }

    #[test]
    fn a_weak_start_waits_for_a_better_one() {
        // one start left: today's 6 points would take the place of Thursday's 15
        let starts = [sure(0, 6.0), sure(3, 15.0)];
        assert_eq!(best_use(&starts, &limit(12.0, 11.0, 0.0), on(0)).made, [0.0, 1.0]);
        // and not of a worse one
        let starts = [sure(0, 16.0), sure(3, 15.0)];
        assert_eq!(best_use(&starts, &limit(12.0, 11.0, 0.0), on(0)).made, [1.0, 0.0]);
    }

    #[test]
    fn the_day_that_reaches_the_limit_counts_whole() {
        // one start left, and three on Thursday that all count
        let starts = [sure(0, 16.0), sure(3, 9.0), sure(3, 8.0), sure(3, 7.0), sure(4, 20.0)];
        let best = best_use(&starts, &limit(12.0, 11.0, 0.0), on(0));
        assert_eq!((best.made, best.value), (vec![0.0, 1.0, 1.0, 1.0, 0.0], 24.0));
    }

    #[test]
    fn a_limit_reached_leaves_nothing_but_what_the_day_began_with() {
        let starts = [sure(0, 9.0), sure(1, 9.0)];
        // reached before today
        assert_eq!(best_use(&starts, &limit(12.0, 12.0, 0.0), on(0)).made, [0.0, 0.0]);
        // reached this afternoon: tonight's still counts
        assert_eq!(best_use(&starts, &limit(12.0, 11.0, 1.0), on(0)).made, [1.0, 0.0]);
        // ESPN scales it by the matchup's days: 18.86 in eleven, so a 19th start on a day of its own counts
        assert_eq!(best_use(&starts, &limit(18.857142854, 17.0, 0.0), on(0)).made, [1.0, 1.0]);
        assert_eq!(best_use(&starts, &limit(18.857142854, 18.0, 0.0), on(0)).made, [1.0, 0.0]);
    }

    #[test]
    fn it_is_the_best_of_every_way_there_is() {
        // a small generator, so the case is the same on every run
        let mut seed = 7u64;
        let mut draw = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..300 {
            let starts: Vec<Start> = (0..1 + draw(9)).map(|_| sure(draw(5), draw(30) as f64)).collect();
            let limit = limit(4.0, draw(5) as f64, draw(3) as f64);
            let best = best_use(&starts, &limit, on(0));
            assert!((best.value - every_way(&starts, &limit)).abs() < 1e-9, "{starts:?} {limit:?} {best:?}");
            let made: f64 = starts.iter().zip(&best.made).map(|(s, m)| s.value * m).sum();
            assert!((best.value - made).abs() < 1e-9);
        }
    }

    #[test]
    fn a_start_that_may_not_happen_uses_one_up_only_when_it_does() {
        // one left: an even chance of 20 points on Tuesday, then a sure 8 on Friday
        let starts = [Start { day: on(1), value: 10.0, chance: 0.5, fixed: false }, sure(4, 8.0)];
        let best = best_use(&starts, &limit(12.0, 11.0, 0.0), on(0));
        assert_eq!((best.made, best.value), (vec![1.0, 0.5], 14.0));
    }

    #[test]
    fn a_start_made_whatever_comes_closes_the_week_as_often_as_it_happens() {
        // one left, and 15 points on Thursday. Today's 5 are made in any case, 95 times in 100: then Thursday
        // counts for nothing most of the time, and today's other 6 are worth making too
        let pinned = Start { day: on(0), value: 5.0, chance: 0.95, fixed: true };
        let best = best_use(&[sure(0, 6.0), sure(3, 15.0), pinned], &limit(12.0, 11.0, 0.0), on(0));
        assert_eq!((best.made, best.value), (vec![1.0, 0.0, 1.0], 11.0));
        // as likely as not, Thursday's is worth waiting for
        let pinned = Start { day: on(0), value: 5.0, chance: 0.5, fixed: true };
        let best = best_use(&[sure(0, 6.0), sure(3, 15.0), pinned], &limit(12.0, 11.0, 0.0), on(0));
        assert_eq!((best.made, best.value), (vec![0.0, 0.5, 1.0], 12.5));
    }

    #[test]
    fn a_start_is_worth_what_it_adds_to_his_bat() {
        let of = |share: f64, bat: Option<f64>| {
            let instead = bat.map(|value| (0, Night { value, chance: 0.5 }));
            StartDay { part: Part::of(Some(share), 1.0), instead }
        };
        assert_eq!((of(1.0, None).gain(12.0), of(0.25, None).gain(12.0)), (12.0, 3.0));
        assert_eq!((of(1.0, Some(8.0)).gain(12.0), of(1.0, Some(30.0)).gain(12.0)), (8.0, -3.0));
        // he relieves for more than his bat adds
        assert_eq!((of(0.25, Some(8.0)).gain(12.0), of(0.25, Some(8.0)).otherwise(12.0)), (3.0, None));
    }

    #[test]
    fn a_night_that_is_partly_a_start_keeps_its_relief() {
        let part = Part::of(Some(0.25), 0.8);
        assert_eq!((part, part.mostly()), (Part { share: 0.25, chance: 0.2 }, false));
        assert_eq!((part.counted(1.0), part.counted(0.0)), (1.0, 0.75));
        assert!(!Part::of(None, 1.0).is_start());
    }
}
