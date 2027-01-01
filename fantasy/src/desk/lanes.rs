//! Stream lanes on the Week desk: who holds a lane's spot each day of the week, and its projection as a
//! chain of previewed free agents. A port of the frontend's `lib/lanes.ts`.
//!
//! The server decides each day afresh, before that day's games, and stores each lane's latest
//! projection (from the day it last decided on). The days before that are told by the lane's events: a
//! switch with its pickup's outcome, a keep, a day it couldn't act on.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::week::grid::{Incoming, Takes};
use crate::week::source::{DayGame, DayKind, GameStatus, SourcePlayer, WeekDay};

/// A player in a lane.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LanePlayer {
    pub player_id: i64,
    pub name: String,
    pub team: Option<String>,
    pub nba_player_id: Option<i64>,
}

/// One lane as the backend stores it: the fields its row and its preview read.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "StreamLane")]
#[serde(default)]
pub struct Lane {
    pub id: i64,
    /// "active", "paused" or "ended".
    pub status: String,
    /// Who holds the spot now, and who held it when the lane started.
    pub holder: LanePlayer,
    pub original: LanePlayer,
    pub events: Vec<LaneEvent>,
    pub projection: Option<LaneProjection>,
}

/// A team streams up to this many spots at once, one lane each (the backend refuses a fifth).
const MOST: usize = 4;

/// Why the team's open lanes leave no room for one on this player's spot; none when they do.
pub fn room_refusal(open: &[Lane], player: i64) -> Option<String> {
    if open.iter().any(|l| l.holder.player_id == player) {
        return Some("A stream lane is streaming this spot.".to_string());
    }
    let full = open.len() >= MOST;
    full.then(|| format!("You're streaming {MOST} spots already: stop a lane to stream this one."))
}

/// What a lane did on one day.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LaneEvent {
    pub id: i64,
    pub action: String,
    pub nba_date: Option<String>,
    pub add: Option<LanePlayer>,
    pub pickup_status: Option<String>,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

/// What a lane plans for the days ahead.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LaneProjection {
    pub days: Vec<LaneDay>,
}

/// Who a lane plans to hold on one day.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LaneDay {
    pub nba_date: String,
    pub player: LanePlayer,
    pub switch: bool,
    /// What he adds to the day's lineup.
    pub value: f64,
}

/// How a lane's day went, or is planned to.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LaneState {
    /// A switch that went through.
    Made,
    /// A switch whose pickup is pending.
    Scheduled,
    /// A switch that didn't go through: the spot's player stayed.
    Failed,
    /// The lane decided to keep him.
    Kept,
    /// No decision was made in time.
    Missed,
    /// The plan ahead, which can change.
    Projected,
}

/// One day of a lane in the week.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct LaneCell {
    /// Who holds the spot that day.
    pub player: LanePlayer,
    pub state: LaneState,
    /// A new player takes the spot this day.
    pub switch: bool,
    /// What he adds to the day's lineup, as projected.
    pub value: Option<f64>,
    /// Who a failed switch would have brought in, and what became of it: a pickup's status or a lane's
    /// reason, for the desk to put in words.
    pub failed: Option<LaneFailure>,
    /// What the lane wrote about a day it missed.
    pub detail: Option<String>,
}

/// A switch that didn't go through.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct LaneFailure {
    pub add: Option<String>,
    pub status: Option<String>,
    pub reason: Option<String>,
}

/// The lane's cell for each day of the week, none outside its days: decided days from its events, the
/// rest from its projection.
pub fn lane_cells(lane: &Lane, days: &[WeekDay]) -> Vec<Option<LaneCell>> {
    let mut events: Vec<&LaneEvent> = lane.events.iter().collect();
    events.sort_by_key(|e| e.id);
    // Who held the spot going into each decided day: the original player, then each switch made.
    let mut holder = &lane.original;
    let mut decided: BTreeMap<&str, LaneCell> = BTreeMap::new();
    for e in events {
        let Some(date) = e.nba_date.as_deref() else { continue };
        let cell = |player: &LanePlayer, state| LaneCell {
            player: player.clone(),
            state,
            switch: matches!(state, LaneState::Made | LaneState::Scheduled),
            value: None,
            failed: None,
            detail: None,
        };
        let added = e.add.as_ref().map(|a| a.name.clone());
        let told = match (e.action.as_str(), &e.add) {
            ("switch", Some(add)) => match e.pickup_status.as_deref().unwrap_or("pending") {
                "executed" => {
                    holder = add;
                    cell(add, LaneState::Made)
                }
                "pending" => cell(add, LaneState::Scheduled),
                status => LaneCell {
                    failed: Some(LaneFailure { add: added, status: Some(status.to_string()), reason: None }),
                    ..cell(holder, LaneState::Failed)
                },
            },
            ("keep", _) => cell(holder, LaneState::Kept),
            ("blocked", _) if e.reason.as_deref() == Some("missed") => {
                LaneCell { detail: e.detail.clone(), ..cell(holder, LaneState::Missed) }
            }
            // A switch that didn't go through: its pickup settled without being made, or it was never
            // scheduled (that player's pickup already was). The spot's player stayed.
            ("blocked", _) => LaneCell {
                failed: Some(LaneFailure { add: added, status: None, reason: e.reason.clone() }),
                ..cell(holder, LaneState::Failed)
            },
            _ => continue,
        };
        decided.insert(date, told);
    }
    let projected = |date: &str| lane.projection.as_ref()?.days.iter().rev().find(|d| d.nba_date == date);
    let day = |d: &WeekDay| {
        let ahead = projected(&d.date);
        if let Some(made) = decided.get(d.date.as_str()) {
            let value = ahead.filter(|a| a.player.player_id == made.player.player_id).map(|a| a.value);
            return Some(LaneCell { value, ..made.clone() });
        }
        ahead.map(|a| LaneCell {
            player: a.player.clone(),
            state: LaneState::Projected,
            switch: a.switch,
            value: Some(a.value),
            failed: None,
            detail: None,
        })
    };
    days.iter().map(day).collect()
}

/// Whether the lane left its spot as it was that day: a keep, a switch that didn't go through, a day
/// missed. The stored projection was made before the outcome, so it can still have a free agent there.
fn passed(cell: Option<&LaneCell>) -> bool {
    cell.is_some_and(|c| matches!(c.state, LaneState::Failed | LaneState::Kept | LaneState::Missed))
}

/// The projection as previewed free agents: each run of days a free agent holds the spot, replacing the
/// lane's holder. Days already played, days the lane passed on and days the holder keeps add nothing.
/// `player` gives a free agent as the grid knows him, his add counting from a day on: that of his first
/// run, so that one who comes back later is the same player with all his games.
pub fn lane_stretches(
    lane: &Lane,
    cells: &[Option<LaneCell>],
    days: &[WeekDay],
    player: impl Fn(&LanePlayer, usize) -> SourcePlayer,
) -> Vec<Incoming> {
    let Some(projection) = &lane.projection else { return Vec::new() };
    let holder = lane.holder.player_id;
    let on = |d: &WeekDay| {
        if d.kind == DayKind::Past || passed(cells.get(d.index).and_then(Option::as_ref)) {
            return None;
        }
        let day = projection.days.iter().rev().find(|p| p.nba_date == d.date)?;
        (day.player.player_id != holder).then_some(&day.player)
    };
    let mut out: Vec<Incoming> = Vec::new();
    // The run open now, by who holds it: its free agent is the last one in `out`.
    let mut open: Option<i64> = None;
    for d in days {
        let next = on(d);
        if open.is_some() && next.map(|p| p.player_id) == open {
            continue;
        }
        if open.is_some() {
            if let Some(last) = out.last_mut() {
                last.until = Some(d.index);
            }
        }
        open = next.map(|p| p.player_id);
        if let Some(p) = next {
            let first = out.iter().find(|x| x.player.id == p.player_id).and_then(|x| x.from).unwrap_or(d.index);
            out.push(Incoming {
                player: player(p, first),
                replaces: holder,
                from: Some(d.index),
                until: None,
                takes: Takes::Best,
            });
        }
    }
    out
}

/// A grid player for a projected free agent the pool doesn't list: a game on each day the projection
/// has him adding something, at that value. A projection doesn't say what he plays, so he is seated in the
/// slot that takes anyone, which the preview treats as "fits somewhere"; in a sport without one, nowhere.
pub fn projected_player(p: &LanePlayer, projection: &LaneProjection, sport: Sport, days: &[WeekDay]) -> SourcePlayer {
    let value =
        |date: &str| projection.days.iter().rev().find(|d| d.player.player_id == p.player_id && d.nba_date == date);
    let best = projection.days.iter().filter(|d| d.player.player_id == p.player_id).map(|d| d.value);
    let game = |d: &WeekDay| {
        value(&d.date).filter(|v| v.value > 0.0).map(|_| DayGame {
            opp: None,
            time: None,
            date: None,
            status: GameStatus::Scheduled,
            fpts: None,
            clock: None,
            on_court: false,
            remaining: 1.0,
            out: false,
            line: None,
            expected: None,
            expected_else: None,
            ruling: None,
        })
    };
    SourcePlayer {
        id: p.player_id,
        name: p.name.clone(),
        team: p.team.clone().unwrap_or_default(),
        nba_id: p.nba_player_id,
        avg: best.fold(0.0, f64::max),
        day_avg: None,
        season: None,
        injury: None,
        eligible: sport.anyones_slot().into_iter().collect(),
        games: days.iter().map(game).collect(),
    }
}
