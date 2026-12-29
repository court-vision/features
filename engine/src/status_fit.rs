//! The chance behind each injury status, fitted again every morning: how often a player given "questionable"
//! at 10 AM went on to play. A morning prices a player with a status on the newest fit adopted (`load::adopted_table`),
//! and on the hand-set chance where none is.
//!
//! The data platform sends the samples, since telling what a player's status was at 10 AM takes a replay of the injury
//! reports it stores, and it stores what is answered here. A sample is a player on a game date: the status he had, and
//! whether he played.
//!
//! A status's chance is the share who played, for regulars and for everybody else apart (`load::is_regular`, the same
//! split a morning prices him by), and only when `MIN_SAMPLES` or more had it. A status with fewer gets no number. There
//! is no pull toward the hand-set chances where there is a number: the model wants honest chances, and any caution is
//! left to the callers. "out" is not fitted, since the projection reads it as a certain miss, and "available" sets
//! nothing.
//!
//! It is adopted when it beats the hand-set chances on days it has not seen: fitted on the earlier two thirds of the
//! dates and scored on the later third (the Brier score, over the samples it has a number for). The table in use was
//! fitted on most of the days that are held out, so it would always look good beside a new one, and is not asked. What
//! is answered is then fitted on every date.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::load::{is_regular, FIXED, OTHER, REGULAR};
use crate::pyfloat;

/// The fewest players with a status that a chance is fitted on.
const MIN_SAMPLES: usize = 20;
const FIT_SHARE: f64 = 2.0 / 3.0;
/// The decimals a chance is kept at, and a score.
const CHANCE_DECIMALS: usize = 4;
const SCORE_DECIMALS: usize = 6;

/// One player on one game date: the status he had that morning, and whether he played.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusSample {
    pub player_id: i64,
    pub game_date: NaiveDate,
    pub status: String,
    pub played: bool,
}

/// The samples of the last weeks to fit the chance behind each injury status on.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusFitRequest {
    pub samples: Vec<StatusSample>,
}

impl StatusFitRequest {
    pub fn players(&self) -> Vec<i64> {
        self.samples.iter().map(|s| s.player_id).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// The first and the last date with a sample.
    pub fn days(&self) -> Option<(NaiveDate, NaiveDate)> {
        let days = || self.samples.iter().map(|s| s.game_date);
        Some((days().min()?, days().max()?))
    }
}

/// How many players had a status, and how many of them played.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StatusSeen {
    pub players: usize,
    pub played: usize,
}

/// The chance behind each status, by role (`regular` and `other`), and how it did against the hand-set ones.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StatusFit {
    /// Role, then status, to the chance he plays. A status that too few had is not in it.
    pub chances: BTreeMap<String, BTreeMap<String, f64>>,
    /// Role, then every status seen.
    pub samples: BTreeMap<String, BTreeMap<String, StatusSeen>>,
    /// The players it was scored on, and both scores on them: how far off the hand-set chances were, and
    /// these. None: there was nobody to score it on.
    pub test_players: usize,
    pub brier_fixed: Option<f64>,
    pub brier_fitted: Option<f64>,
    /// It beat the hand-set chances, and there is a number in it: mornings may price on it.
    pub adopted: bool,
}

/// A sample with the role he was in that day.
type Placed<'a> = (&'static str, &'a StatusSample);

fn seen(samples: &[Placed]) -> BTreeMap<String, BTreeMap<String, StatusSeen>> {
    let mut out: BTreeMap<String, BTreeMap<String, StatusSeen>> =
        [REGULAR, OTHER].map(|role| (role.to_string(), BTreeMap::new())).into();
    for (role, s) in samples {
        let seen = out.get_mut(*role).unwrap().entry(s.status.clone()).or_default();
        seen.players += 1;
        seen.played += usize::from(s.played);
    }
    out
}

/// Role, then status, to the share who played, for the statuses with a hand-set chance that enough had.
fn shares(samples: &[Placed]) -> BTreeMap<String, BTreeMap<String, f64>> {
    let share = |by: BTreeMap<String, StatusSeen>| {
        by.into_iter()
            .filter(|(status, seen)| seen.players >= MIN_SAMPLES && fixed(status).is_some())
            .map(|(status, seen)| (status, pyfloat::round(seen.played as f64 / seen.players as f64, CHANCE_DECIMALS)))
            .collect()
    };
    seen(samples).into_iter().map(|(role, by)| (role, share(by))).collect()
}

fn fixed(status: &str) -> Option<f64> {
    FIXED.iter().find(|(s, _)| *s == status).map(|(_, chance)| *chance)
}

/// Fitted on the earlier two thirds of the dates and scored on the later third: how many samples it has a
/// number for, the hand-set chances' score on them, and its own.
fn held_out(samples: &[Placed]) -> Option<(usize, f64, f64)> {
    let days: Vec<NaiveDate> = samples.iter().map(|(_, s)| s.game_date).collect::<BTreeSet<_>>().into_iter().collect();
    if days.len() < 2 {
        return None;
    }
    let cut = ((days.len() as f64 * FIT_SHARE).ceil() as usize).clamp(1, days.len() - 1);
    let (before, after): (Vec<Placed>, Vec<Placed>) = samples.iter().partition(|(_, s)| s.game_date < days[cut]);
    let table = shares(&before);
    let scored: Vec<(f64, f64, f64)> = after
        .iter()
        .filter_map(|(role, s)| {
            Some((*table[*role].get(&s.status)?, fixed(&s.status)?, if s.played { 1.0 } else { 0.0 }))
        })
        .collect();
    if scored.is_empty() {
        return None;
    }
    let score = |squares: Vec<f64>| pyfloat::round(pyfloat::sum(squares) / scored.len() as f64, SCORE_DECIMALS);
    let hand = score(scored.iter().map(|(_, hand, played)| (hand - played) * (hand - played)).collect());
    let own = score(scored.iter().map(|(own, _, played)| (own - played) * (own - played)).collect());
    Some((scored.len(), hand, own))
}

/// The fit. `minutes`: each player's games before the days of the samples, as (date, minutes) (`load::minutes_before`).
pub fn fit(req: &StatusFitRequest, minutes: &HashMap<i64, Vec<(NaiveDate, f64)>>) -> StatusFit {
    let placed: Vec<Placed> = req
        .samples
        .iter()
        .map(|s| {
            let regular = minutes.get(&s.player_id).is_some_and(|games| is_regular(games, s.game_date));
            (if regular { REGULAR } else { OTHER }, s)
        })
        .collect();
    let (chances, tested) = (shares(&placed), held_out(&placed));
    StatusFit {
        adopted: tested.is_some_and(|(_, hand, own)| own < hand) && chances.values().any(|by| !by.is_empty()),
        test_players: tested.map_or(0, |(n, _, _)| n),
        brier_fixed: tested.map(|(_, hand, _)| hand),
        brier_fitted: tested.map(|(_, _, own)| own),
        samples: seen(&placed),
        chances,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const REGULARS: i64 = 100;

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap() + Duration::days(n)
    }

    /// `played` of `players` with a status on a day, each a player of his own from `first` on.
    fn told(n: i64, status: &str, first: i64, players: i64, played: i64) -> Vec<StatusSample> {
        (0..players)
            .map(|i| StatusSample {
                player_id: first + i,
                game_date: day(n),
                status: status.into(),
                played: i < played,
            })
            .collect()
    }

    /// The players under `REGULARS` played three games at 30 minutes in November; nobody else did.
    fn minutes() -> HashMap<i64, Vec<(NaiveDate, f64)>> {
        (0..REGULARS).map(|pid| (pid, (1..=3).map(|n| (day(-n), 30.0)).collect())).collect()
    }

    fn of(samples: Vec<Vec<StatusSample>>) -> StatusFit {
        fit(&StatusFitRequest { samples: samples.into_iter().flatten().collect() }, &minutes())
    }

    #[test]
    fn a_status_is_the_share_who_played_by_role_once_enough_had_it() {
        let found = of(vec![
            told(1, "questionable", 0, 20, 13),
            told(1, "questionable", REGULARS, 19, 2),
            told(1, "probable", REGULARS + 50, 40, 30),
        ]);
        assert_eq!(found.chances["regular"], BTreeMap::from([("questionable".to_string(), 0.65)]));
        // one short of enough gets no number, and is still counted
        assert_eq!(found.chances["other"], BTreeMap::from([("probable".to_string(), 0.75)]));
        assert_eq!(found.samples["other"]["questionable"], StatusSeen { players: 19, played: 2 });
        // one date can't hold any out, so nothing says it is better
        assert_eq!((found.test_players, found.brier_fixed, found.adopted), (0, None, false));
    }

    #[test]
    fn out_and_available_are_counted_and_never_fitted() {
        let found = of(vec![told(1, "out", 0, 40, 1), told(2, "available", 0, 40, 38)]);
        assert!(found.chances.values().all(BTreeMap::is_empty));
        assert_eq!(found.samples["regular"]["out"], StatusSeen { players: 40, played: 1 });
        assert!(!found.adopted);
    }

    #[test]
    fn it_is_adopted_when_it_beats_the_hand_set_chances_on_later_days() {
        // the hand-set chance of questionable is 0.15: they mostly play, on the days it is fitted and the one held out
        let plays = of((0..3).map(|n| told(n, "questionable", 0, 30, 21)).collect());
        assert_eq!((plays.test_players, plays.brier_fitted, plays.adopted), (30, Some(0.21), true));
        assert_eq!(plays.brier_fixed, Some(0.5125));
        // and here nobody plays on the last day, as the hand-set chance says
        let turned = of((0..3).map(|n| told(n, "questionable", 0, 30, if n < 2 { 21 } else { 0 })).collect());
        assert_eq!((turned.brier_fixed, turned.brier_fitted, turned.adopted), (Some(0.0225), Some(0.49), false));
        // what is answered is fitted on every day, the one held out included
        assert_eq!(turned.chances["regular"]["questionable"], 0.4667);
    }

    #[test]
    fn a_player_is_a_regular_by_the_games_before_the_day() {
        // three games by day 0; the third is his first day's own, so he is not one yet
        let games = HashMap::from([(1, vec![(day(-9), 20.0), (day(-4), 20.0), (day(0), 20.0)])]);
        let asked = |n: i64| StatusFitRequest { samples: told(n, "probable", 1, 1, 1) };
        assert_eq!(fit(&asked(0), &games).samples["other"].len(), 1);
        assert_eq!(fit(&asked(1), &games).samples["regular"].len(), 1);
    }
}
