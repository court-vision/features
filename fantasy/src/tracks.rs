//! Where a team's points come from over a window, against the league's other rosters (the Team
//! desk's "Where your points come from" and the total over its tiers).
//!
//! Every roster's window is split the same way, from its players' prices (`values::price_league`):
//!
//! - `lineup`: what its lineup scores, every seat filled best first each day;
//! - the lineup's points by the groups the sport's positions fall in ([`Sport::position_groups`]):
//!   `guards`, `forwards` and `centers` in basketball, and a `position` track for each position
//!   anywhere else. A player eligible at two groups counts half to each;
//! - `bench`: points its players score that its lineup has no seat for (fewer is better);
//! - `depth`: what the three best players past the starters are worth;
//! - `missed`: each player's points per game times the games he's expected to miss (fewer is
//!   better).

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::Serialize;
use sport::slots::Group;
use sport::Sport;

use crate::price::Player;
use crate::projection::median;
use crate::values::{Price, Tier};
use crate::{r1, round};

/// What a track measures of a roster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    pub id: &'static str,
    /// The position whose points it adds up, on a `position` track.
    pub position: Option<&'static str>,
    /// More is better.
    pub higher: bool,
}

/// A sport's tracks in the order they are drawn.
pub fn measures(sport: Sport) -> Vec<Measure> {
    let of = |id, higher| Measure { id, position: None, higher };
    let mut out = vec![of("lineup", true)];
    out.extend(sport.position_groups().iter().map(|group| match group.name {
        Some(id) => of(id, true),
        None => Measure { position: group.positions.first().copied(), ..of("position", true) },
    }));
    out.extend([of("bench", false), of("depth", true), of("missed", false)]);
    out
}

/// How many players past the starters count as a roster's depth.
const DEPTH: usize = 3;

/// Two sums this close are the same (they are added up in different orders).
const SAME: f64 = 1e-9;

/// How many starters a league seats: the sport's usual lineup when its slots aren't known.
pub fn starters(sport: Sport, seats: &[String]) -> usize {
    if !seats.is_empty() {
        return seats.len();
    }
    let slots = sport.slots();
    let usual = sport.usual_lineup().into_iter().filter(|&(slot, _)| slots.is_active(slot));
    usual.map(|(_, count)| count as usize).sum()
}

/// One place a team's points come from: your team's number among every roster's.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PointsTrack")]
pub struct Track {
    /// `lineup`, `guards`, `forwards`, `centers`, `position`, `bench`, `depth` or `missed`.
    pub id: &'static str,
    /// The position a `position` track is about ("QB"), left out of every other one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<&'static str>,
    /// More is better; false for the bench and missed games, where fewer is.
    pub higher: bool,
    pub you: f64,
    pub median: f64,
    /// The playoff line: the Nth best, N the league's playoff spots.
    pub line: f64,
    pub best: f64,
    pub worst: f64,
    /// 1 = best; teams level with each other share the better rank.
    pub rank: usize,
    pub teams: usize,
}

/// Your number among every roster's (yours included).
pub fn spread(measure: Measure, you: f64, all: &[f64], playoff_teams: usize) -> Track {
    let Measure { id, position, higher } = measure;
    let mut order = all.to_vec();
    order.sort_by(|a, b| {
        let best_first = if higher { b.partial_cmp(a) } else { a.partial_cmp(b) };
        best_first.unwrap_or(std::cmp::Ordering::Equal)
    });
    let n = order.len();
    let spots = if playoff_teams == 0 { n.div_ceil(2) } else { playoff_teams };
    let at = |i: usize| order.get(i).copied().unwrap_or(you);
    let better = |v: f64| if higher { v > you + SAME } else { v < you - SAME };
    Track {
        id,
        position,
        higher,
        you: round(you, 2),
        median: round(median(all), 2),
        line: round(at(spots.min(n).max(1) - 1), 2),
        best: round(at(0), 2),
        worst: round(at(n.max(1) - 1), 2),
        rank: 1 + all.iter().filter(|&&v| better(v)).count(),
        teams: n,
    }
}

/// His share of each group: split evenly over the ones he can start at.
pub fn group_shares(slots: &BTreeSet<String>, groups: &[Group]) -> Vec<f64> {
    let plays: Vec<bool> = groups.iter().map(|g| g.positions.iter().any(|p| slots.contains(*p))).collect();
    let n = plays.iter().filter(|&&at| at).count();
    plays.into_iter().map(|at| if at { 1.0 / n as f64 } else { 0.0 }).collect()
}

/// One roster's number on each of its sport's `measures`, in their order.
pub fn sums(sport: Sport, players: &[Player], prices: &[Price], starters: usize) -> Vec<f64> {
    let groups = sport.position_groups();
    let (mut lineup, mut bench, mut missed) = (0.0, 0.0, 0.0);
    let mut by_group = vec![0.0; groups.len()];
    for (p, price) in players.iter().zip(prices) {
        let started = price.started.unwrap_or(0.0);
        lineup += started;
        for (sum, share) in by_group.iter_mut().zip(group_shares(&p.slots, &groups)) {
            *sum += started * share;
        }
        bench += (price.value - started).max(0.0);
        missed += price.per_game * (price.team_games as f64 - price.games).max(0.0);
    }
    let mut values: Vec<f64> = prices.iter().map(|p| p.value).collect();
    values.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let depth = crate::sum(values.into_iter().skip(starters).take(DEPTH));
    let mut out = vec![lineup];
    out.extend(by_group);
    out.extend([bench, depth, missed]);
    out
}

/// Your team on each track, from every roster's sums (`mine` is yours among them). A position no
/// lineup scores from has no track: a league that starts no kicker has nothing to say of one.
pub fn tracks(sport: Sport, all: &[Vec<f64>], mine: usize, playoff_teams: usize) -> Vec<Track> {
    let on = |(i, measure): (usize, Measure)| {
        let league: Vec<f64> = all.iter().map(|s| s[i]).collect();
        let played = measure.position.is_none() || league.iter().any(|&v| v > 0.0);
        played.then(|| spread(measure, league[mine], &league, playoff_teams))
    };
    measures(sport).into_iter().enumerate().filter_map(on).collect()
}

/// Your starters' tiers against the league's average, added up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "StartersEdge")]
pub struct Edge {
    /// Your Nth best less the league's average Nth best, over the tiers.
    pub total: f64,
    /// Tiers where you beat the average, of `tiers`.
    pub ahead: usize,
    /// Your starters' tiers.
    pub tiers: usize,
    /// The tier you lead the league by most, when you lead at any.
    pub best: Option<usize>,
    /// The tier you trail the league by most, when you trail at any.
    pub worst: Option<usize>,
}

/// The edge over your first `starters` tiers; None when none of them holds a player of yours.
pub fn edge(tiers: &[Tier], starters: usize) -> Option<Edge> {
    let top: Vec<(usize, f64)> =
        tiers.iter().filter(|t| t.tier <= starters).filter_map(|t| Some((t.tier, t.vs_average?))).collect();
    if top.is_empty() {
        return None;
    }
    let mut out = Edge { tiers: top.len(), ..Edge::default() };
    let (mut most, mut least) = (0.0, 0.0);
    for &(tier, diff) in &top {
        out.total += diff;
        if diff > 0.0 {
            out.ahead += 1;
        }
        if diff > most {
            (most, out.best) = (diff, Some(tier));
        }
        if diff < least {
            (least, out.worst) = (diff, Some(tier));
        }
    }
    out.total = r1(out.total);
    Some(out)
}
