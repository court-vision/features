//! Value over a window: every player in a league priced for any run of its matchups, under the
//! league's own scoring (the backend's `services/league_values.py`, whose docstring has the
//! reasoning).
//!
//! - `games`: his expected games, each of his NBA team's games in the window at his chance to play
//!   it. A game already under way today counts only for a rostered player it locked in a starting
//!   slot, and only for what is left of it.
//! - `value`: what he scores if every game he plays counts: each night's value times its chance (and
//!   share left), summed. A game that would cost points adds nothing, since he can sit it.
//! - `started`: for a rostered player, what he adds to his own roster's lineup over the window,
//!   seated each day as the projection seats rosters. `value - started` sits on the bench.
//! - `season_value` and the ranks: the same for the rest of the fantasy season, and each player's
//!   place among every player priced.
//!
//! The tiers set each roster against the rest of the league: its best player's window value against
//! the other rosters' best, its second against their second, down the roster; `lineup_tiers` does it
//! with what each adds to his own lineup. `tracks` splits the same window by where the points come from.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::odds::playoff_rounds;
use crate::price::{Player, Priced};
use crate::projection::{incomplete_weeks, matchup_weeks, median};
use crate::request::LeagueRequest;
use crate::seat::{active_slots, is_starting, seat_day};
use crate::tracks::{self, Edge, Track};
use crate::{r1, round, Refused};

pub const DEFAULT_WINDOW: &str = "this_week";

/// A window: a preset (`this_week`, `next_4`, `to_playoffs`, `playoffs`, `rest_of_season`), or its
/// first and last matchup, which win over the preset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowIn {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub first: Option<i64>,
    #[serde(default)]
    pub last: Option<i64>,
}

/// The league's last matchup: the regular season, then a round per halving of the field.
pub fn final_matchup(regular: i64, playoff_teams: i64, teams: usize) -> i64 {
    regular + playoff_rounds(playoff_teams.max(0).min(teams as i64)) as i64
}

fn window_error(code: &str, message: impl Into<String>) -> Refused {
    Refused::new(code, message)
}

/// The window's first and last matchup (see `WindowIn`). A window under way starts at the current
/// matchup.
pub fn window_range(w: &WindowIn, current: i64, regular: i64, final_m: i64) -> Result<(i64, i64), Refused> {
    let (lo, hi) = if w.first.is_some() || w.last.is_some() {
        let lo = w.first.unwrap_or(current);
        let hi = w.last.unwrap_or(lo);
        if lo > hi {
            return Err(window_error("LEAGUE_VALUES_BAD_WINDOW", "The window's first matchup comes after its last"));
        }
        if lo < 1 || hi > final_m {
            return Err(window_error(
                "LEAGUE_VALUES_BAD_WINDOW",
                format!("This league's matchups run from 1 to {final_m}"),
            ));
        }
        (lo, hi)
    } else {
        let key = w.key.as_deref().unwrap_or(DEFAULT_WINDOW);
        if key == "playoffs" && final_m <= regular {
            return Err(window_error("LEAGUE_VALUES_NO_PLAYOFFS", "This league has no playoff matchups"));
        }
        let (lo, hi) = match key {
            "this_week" => (current, current),
            "next_4" => (current, current + 3),
            "to_playoffs" => (current, regular),
            "playoffs" => (regular + 1, final_m),
            "rest_of_season" => (current, final_m),
            other => return Err(window_error("LEAGUE_VALUES_BAD_WINDOW", format!("Unknown window '{other}'"))),
        };
        (lo, hi.min(final_m))
    };
    if hi < current || current > final_m {
        return Err(window_error("LEAGUE_VALUES_WINDOW_OVER", "That window is already over"));
    }
    Ok((lo.max(current), hi))
}

/// One day of a window: the date and the NBA teams that play it.
pub type Day<'a> = (NaiveDate, &'a BTreeSet<String>);

/// The calendar weeks of matchups `first` to `last`, and their days from `from` on, each with the
/// NBA teams that play it. A week the calendar doesn't carry has no days.
pub fn window_days<'a>(
    req: &LeagueRequest,
    priced: &'a Priced,
    first: i64,
    last: i64,
    from: NaiveDate,
) -> (Vec<i64>, Vec<Day<'a>>) {
    let mut numbers: Vec<i64> = Vec::new();
    for m in first..=last {
        for w in matchup_weeks(&req.periods, m) {
            if !numbers.contains(&w) {
                numbers.push(w);
            }
        }
    }
    let by_number: HashMap<i64, _> = priced.weeks.iter().map(|w| (w.number, w)).collect();
    let mut days = Vec::new();
    for n in &numbers {
        if let Some(w) = by_number.get(n) {
            for (day, teams) in w.dates().zip(&w.days) {
                if day >= from {
                    days.push((day, teams));
                }
            }
        }
    }
    (numbers, days)
}

/// His game days left in `days`, and the games he's expected to play in them. A game under
/// way today counts only for a rostered player not on his bench or IR, for the share still to play.
pub fn expected_games(
    p: &Player,
    days: &[Day],
    today: NaiveDate,
    left: Option<&BTreeMap<String, f64>>,
    rostered: bool,
) -> (usize, f64, f64) {
    let (mut team_games, mut games, mut value) = (0usize, 0.0, 0.0);
    for &(day, _) in days {
        let Some(night) = p.night(day) else { continue };
        let mut share = 1.0;
        let (mut plays, mut adds) = (night.chance, night.worth());
        if let (Some(left), true, Some(team)) = (left, day == today, p.team.as_ref()) {
            if let Some(&l) = left.get(team) {
                if !rostered || p.slot.as_deref().is_some_and(|s| !is_starting(s)) {
                    continue;
                }
                share = l.clamp(0.0, 1.0);
                if share <= 0.0 {
                    continue;
                }
                // his slot is locked: what it brings in, whatever that is
                (plays, adds) = p.night_held(day).map_or((0.0, 0.0), |n| (n.chance, n.expected()));
            }
        }
        team_games += 1;
        games += plays * share;
        value += adds * share;
    }
    (team_games, games, value)
}

/// Each value's rank among all of them, 1 = most; equal values share the better rank.
pub fn rank_all(values: &[f64]) -> Vec<usize> {
    let mut desc: Vec<f64> = values.iter().map(|v| -v).collect();
    desc.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values.iter().map(|v| 1 + desc.partition_point(|x| *x < -v)).collect()
}

/// One player priced over the window and the rest of the season.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PlayerPrice")]
pub struct Price {
    pub per_game: f64,
    pub team_games: usize,
    pub games: f64,
    pub value: f64,
    pub season_games: f64,
    pub season_value: f64,
    /// In his own roster's lineup; None for a free agent.
    pub started: Option<f64>,
    pub window_rank: usize,
    pub season_rank: usize,
    pub projected: bool,
    pub unplayed: bool,
    /// His NBA team, as priced (the engine's where it has one).
    pub team: Option<String>,
}

/// Every player in the league priced over a window and the rest of the season.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct LeagueValues {
    pub window: PricedWindow,
    /// The league's last matchup, playoffs included.
    pub final_matchup: i64,
    /// The last day of the fantasy season.
    pub season_end: Option<NaiveDate>,
    /// A list per roster, in the request's order, a price per player.
    pub rostered: Vec<Vec<Price>>,
    /// In the request's order.
    pub free_agents: Vec<Price>,
    /// How many starters the league seats.
    pub starters: usize,
    /// Where your team's points come from, against every roster's. Empty when none of the rosters is
    /// yours, or yours has nobody on it.
    pub tracks: Vec<Track>,
    /// Null when none of your starters' tiers holds a player of yours.
    pub edge: Option<Edge>,
    /// Best players first.
    pub tiers: Vec<Tier>,
    /// The same by what each player adds to his own roster's lineup (`started`): one roster's come to
    /// what its lineup scores, so what is ahead or behind here is of the teams' points.
    pub lineup_tiers: Vec<Tier>,
}

/// The window that was priced, as the league's calendar has it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PricedWindow {
    /// The preset that was asked for, if one was.
    pub key: Option<String>,
    pub first_matchup: i64,
    pub last_matchup: i64,
    /// Its calendar weeks.
    pub weeks: Vec<i64>,
    /// Its first day from today on.
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub days: usize,
    /// Whether it reaches into the playoffs.
    pub playoffs: bool,
    pub schedule_incomplete: bool,
    /// Its weeks with games the NBA hasn't set yet.
    pub incomplete_weeks: Vec<i64>,
}

/// The league's Nth-best players: every roster's Nth-best window value, and yours among them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Tier {
    /// N, from 1.
    pub tier: usize,
    /// Null when your roster has no Nth player.
    pub you: Option<f64>,
    pub rank: Option<usize>,
    pub average: f64,
    /// Yours less the league's average, as both are shown.
    pub vs_average: Option<f64>,
    pub median: f64,
    pub best: f64,
    pub worst: f64,
    /// The rosters with an Nth player.
    pub teams: usize,
}

/// Every rostered player and each free agent priced over matchups `first` to `last` and the rest of
/// the season, with the ranks and tiers. Rostered prices come back per roster in roster order, free
/// agents in the order given.
pub fn price_league(req: &LeagueRequest, priced: &Priced, window: &WindowIn) -> Result<LeagueValues, Refused> {
    let today = req.today;
    let teams = priced.rosters.len();
    let regular = req.regular_season_matchups;
    let final_m = final_matchup(regular, req.playoff_teams, teams);
    let (first, last) = window_range(window, req.current_matchup, regular, final_m)?;
    let slots = active_slots(&req.roster_slots);
    let left = req.today_left.as_ref();
    let (window_weeks, days) = window_days(req, priced, first, last, today);
    let (_, season) = window_days(req, priced, req.current_matchup, final_m, today);
    let incomplete = incomplete_weeks(&priced.weeks, priced.known_from);

    // every player's numbers before the ranks: (player, rostered, started)
    let mut raw: Vec<(&Player, bool, Option<f64>)> = Vec::new();
    for r in &priced.rosters {
        let refs: Vec<&Player> = r.players.iter().collect();
        let mut seated = vec![0.0; refs.len()];
        for &(day, ts) in &days {
            if !ts.is_empty() {
                let (seats, _) = seat_day(&refs, day, &slots, if day == today { left } else { None });
                for (s, v) in seated.iter_mut().zip(seats) {
                    *s += v;
                }
            }
        }
        raw.extend(r.players.iter().zip(seated).map(|(p, s)| (p, true, Some(s))));
    }
    raw.extend(priced.free_agents.iter().map(|p| (p, false, None)));

    let numbers: Vec<_> = raw
        .iter()
        .map(|&(p, rostered, started)| {
            let (team_games, games, value) = expected_games(p, &days, today, left, rostered);
            let (_, season_games, season_value) = expected_games(p, &season, today, left, rostered);
            (p, team_games, games, value, season_games, season_value, started)
        })
        .collect();
    let window_values: Vec<f64> = numbers.iter().map(|n| r1(n.3)).collect();
    let season_values: Vec<f64> = numbers.iter().map(|n| r1(n.5)).collect();
    let (window_ranks, season_ranks) = (rank_all(&window_values), rank_all(&season_values));
    let prices: Vec<Price> = numbers
        .iter()
        .enumerate()
        .map(|(i, &(p, team_games, games, _, season_games, _, started))| Price {
            per_game: r1(p.per_game),
            team_games,
            games: round(games, 2),
            value: window_values[i],
            season_games: round(season_games, 2),
            season_value: season_values[i],
            started: started.map(r1),
            window_rank: window_ranks[i],
            season_rank: season_ranks[i],
            projected: p.projected,
            unplayed: p.unplayed,
            team: p.team.clone(),
        })
        .collect();

    let mut rostered: Vec<Vec<Price>> = Vec::new();
    let mut at = 0;
    for r in &priced.rosters {
        rostered.push(prices[at..at + r.players.len()].to_vec());
        at += r.players.len();
    }
    let by_team = |of: fn(&Price) -> f64| -> Vec<(i64, Vec<f64>)> {
        priced.rosters.iter().zip(&rostered).map(|(r, ps)| (r.league_team_id, ps.iter().map(of).collect())).collect()
    };
    let lineup_tiers = tiers(&by_team(|p| p.started.unwrap_or(0.0)), req.mine);
    let tiers = tiers(&by_team(|p| p.value), req.mine);
    let starters = tracks::starters(req.sport, &slots);
    // a roster with nobody on it is not one to be measured against
    let measured: Vec<_> = priced.rosters.iter().zip(&rostered).filter(|(r, _)| !r.players.is_empty()).collect();
    let sums: Vec<_> = measured.iter().map(|(r, ps)| tracks::sums(req.sport, &r.players, ps, starters)).collect();
    let mine = measured.iter().position(|(r, _)| Some(r.league_team_id) == req.mine);
    let playoff_teams = req.playoff_teams.max(0) as usize;
    let incomplete_in: Vec<i64> = window_weeks.iter().copied().filter(|w| incomplete.contains(w)).collect();
    Ok(LeagueValues {
        window: PricedWindow {
            key: window.key.clone(),
            first_matchup: first,
            last_matchup: last,
            weeks: window_weeks,
            start: days.iter().map(|d| d.0).min(),
            end: days.iter().map(|d| d.0).max(),
            days: days.len(),
            playoffs: last > regular,
            schedule_incomplete: !incomplete_in.is_empty(),
            incomplete_weeks: incomplete_in,
        },
        final_matchup: final_m,
        season_end: season.last().map(|d| d.0),
        rostered,
        free_agents: prices[at..].to_vec(),
        starters,
        tracks: mine.map(|m| tracks::tracks(req.sport, &sums, m, playoff_teams)).unwrap_or_default(),
        edge: tracks::edge(&tiers, starters),
        tiers,
        lineup_tiers,
    })
}

/// Each roster's Nth-best number against the league's Nth best, N = 1 down to the deepest
/// roster: where `mine` ranks, the league's average and median, best and worst.
pub fn tiers(values: &[(i64, Vec<f64>)], mine: Option<i64>) -> Vec<Tier> {
    let by_team: Vec<(i64, Vec<f64>)> = values
        .iter()
        .map(|(t, vs)| {
            let mut v = vs.clone();
            v.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            (*t, v)
        })
        .collect();
    let depth = by_team.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    (0..depth)
        .map(|k| {
            let at_k: Vec<(i64, f64)> = by_team.iter().filter(|(_, v)| v.len() > k).map(|(t, v)| (*t, v[k])).collect();
            let mut ordered: Vec<f64> = at_k.iter().map(|x| x.1).collect();
            ordered.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let you = mine.and_then(|m| at_k.iter().find(|x| x.0 == m).map(|x| x.1));
            let average = r1(engine::pyfloat::sum(ordered.iter().copied()) / ordered.len() as f64);
            Tier {
                tier: k + 1,
                you: you.map(r1),
                rank: you.map(|y| 1 + ordered.iter().filter(|&&v| v > y).count()),
                average,
                vs_average: you.map(|y| r1(r1(y) - average)),
                median: r1(median(&ordered)),
                best: r1(ordered[0]),
                worst: r1(ordered[ordered.len() - 1]),
                teams: ordered.len(),
            }
        })
        .collect()
}
