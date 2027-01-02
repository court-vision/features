//! `roster`: everyone on a side, in lineup order: his games this week, what he is worth a game, his
//! health, and what is up with him (protected, streamed, leaving for a pickup).

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::Serialize;

use super::macros::day_label;
use super::read::{health, DayTag, Read, WeekTag};
use crate::desk::duel::{duel_days, group_of, slot_word};
use crate::week::grid::{round1, CellState, GridCell, GridRow, SeatGroup};
use crate::week::source::{avg_on, DayGame, DayKind, GameStatus, SourceOpponent, SourcePlayer};
use crate::week::terminal::{opp_short, positions_of, ShellPlayer};

/// A side's players, in lineup order.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RosterRead")]
#[serde(rename_all = "camelCase")]
pub struct Roster {
    pub week: WeekTag,
    pub team: String,
    /// The opponent's.
    pub them: bool,
    pub days: Vec<DayTag>,
    /// The day the spots are from.
    pub spots: Option<DayTag>,
    pub rows: Vec<Row>,
}

/// A roster spot, and who is in it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RosterRow")]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub slot: String,
    pub group: SeatGroup,
    /// None: an open spot.
    pub player: Option<ShellPlayer>,
    /// Each day's game, none on a day without one.
    pub days: Vec<Option<Cell>>,
    /// His games still to finish, those he is ruled out of left out.
    pub left: usize,
    /// Expected points a game this week, and over the rest of the season.
    pub worth: Option<f64>,
    pub season: Option<f64>,
    pub health: Option<&'static str>,
    /// Why he is out, or may be.
    pub reason: Option<String>,
    pub notes: Vec<String>,
}

/// A player's game on a day.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RosterCell")]
#[serde(rename_all = "camelCase")]
pub struct Cell {
    pub state: CellState,
    pub opp: Option<String>,
    /// Scored, or expected.
    pub points: Option<f64>,
    pub counts: bool,
}

const NOBODY: Row = Row {
    slot: String::new(),
    group: SeatGroup::Active,
    player: None,
    days: Vec::new(),
    left: 0,
    worth: None,
    season: None,
    health: None,
    reason: None,
    notes: Vec::new(),
};

pub(super) fn roster(read: &Read, them: bool) -> Roster {
    let source = read.source();
    let spots = read.default_day();
    let (team, rows) = if them { (&source.opp.name, theirs(read)) } else { (&source.you.name, yours(read)) };
    Roster { week: read.week(), team: team.clone(), them, days: read.days(), spots: read.day(spots), rows }
}

fn yours(read: &Read) -> Vec<Row> {
    let desk = read.desk;
    let source = read.source();
    let by_id: HashMap<i64, &SourcePlayer> =
        source.gone.mine.iter().chain(&source.arriving).chain(&source.mine).map(|p| (p.id, p)).collect();
    let row = |r: &GridRow| {
        let slot = slot_word(&r.slot);
        let group = group_of(&slot);
        let Some(p) = r.player_id.and_then(|id| by_id.get(&id)) else {
            return Row { slot, group, days: vec![None; r.cells.len()], ..NOBODY };
        };
        let games = r.cells.iter().map(|c| (c.state != CellState::None).then(|| cell(c)));
        // Not on the roster yet: he sits nowhere until his day.
        let group = if r.later == Some(true) { SeatGroup::Bench } else { group };
        Row {
            slot,
            group,
            player: Some(ShellPlayer {
                name: p.name.clone(),
                team: Some(p.team.clone()),
                pos: positions_of(source.sport, &p.eligible),
                nba_id: p.nba_id,
                espn_id: Some(p.id),
                r#where: "roster".into(),
            }),
            days: games.collect(),
            left: left(&r.cells),
            worth: Some(worth(p)),
            season: p.season,
            health: health(p.injury.as_deref()),
            reason: reason(&p.games),
            notes: notes(read, p.id, r.later == Some(true)),
        }
    };
    desk.unstaged().rows.iter().map(row).collect()
}

fn cell(c: &GridCell) -> Cell {
    let opp = Some(opp_short(c.opp.as_deref())).filter(|o| !o.is_empty());
    Cell { state: c.state, opp, points: c.value, counts: c.counts }
}

/// What he is worth a game over the games he has left, else his average.
fn worth(p: &SourcePlayer) -> f64 {
    let left: Vec<f64> = p.games.iter().enumerate().filter(|(_, g)| to_play(g)).map(|(d, _)| avg_on(p, d)).collect();
    if left.is_empty() {
        return round1(p.avg);
    }
    round1(left.iter().sum::<f64>() / left.len() as f64)
}

fn to_play(g: &Option<DayGame>) -> bool {
    g.as_ref().is_some_and(|g| g.status != GameStatus::Final && !g.out)
}

/// The games he has left on your roster: none on the days after he leaves it.
fn left(days: &[GridCell]) -> usize {
    days.iter().filter(|c| matches!(c.state, CellState::Upcoming | CellState::Live)).count()
}

/// Our verdict's reason on his next game: "Left Knee; Soreness". The box score's is a code
/// ("INACTIVE_INJURY"), so it gives none.
fn reason(games: &[Option<DayGame>]) -> Option<String> {
    let next = games.iter().flatten().find(|g| g.status != GameStatus::Final)?;
    let ruling = next.ruling.as_ref().filter(|r| r.decided_by.as_deref() != Some("nba_boxscore"))?;
    ruling.reason.clone().filter(|r| !r.is_empty())
}

fn notes(read: &Read, id: i64, later: bool) -> Vec<String> {
    let facts = read.desk.facts;
    let on = |date: chrono::NaiveDate| {
        let date = date.to_string();
        match read.source().days.iter().find(|d| d.date == date) {
            Some(d) => day_label(read.desk, d.index),
            None => date,
        }
    };
    let mut out = Vec::new();
    if later {
        out.push("not on the roster yet".to_string());
    }
    if facts.protected.contains(&id) {
        out.push("protected".to_string());
    }
    if facts.lanes.iter().any(|l| l.status == "active" && l.holder.player_id == id) {
        out.push("stream lane".to_string());
    }
    let leaving = facts.pickups.iter().filter(|p| p.drop == Some(id));
    out.extend(leaving.map(|p| format!("leaves {} for {}", on(p.date), p.add.name)));
    out
}

/// The opponent's players in lineup order, by the spots they hold today.
fn theirs(read: &Read) -> Vec<Row> {
    let source = read.source();
    let slots = source.sport.slots();
    let order: Vec<String> = slots.order().iter().map(|&s| slot_word(&slots.name(s))).collect();
    let mut players: Vec<(String, &SourceOpponent)> =
        source.opponents.iter().map(|o| (slot_word(&o.slot), o)).collect();
    players.sort_by_key(|(slot, _)| {
        let group = match group_of(slot) {
            SeatGroup::Bench => 1,
            SeatGroup::Ir => 2,
            _ => 0,
        };
        (group, order.iter().position(|s| s == slot).unwrap_or(order.len()))
    });
    let past = |d: usize| source.days.get(d).is_some_and(|d| d.kind == DayKind::Past);
    // The days he was in the lineup, as the matchup seats him.
    let started: HashSet<(usize, i64)> = duel_days(source, &read.desk.unstaged(), &[])
        .iter()
        .flat_map(|d| d.rows.iter().filter_map(|r| r.opp.as_ref()).filter(|f| f.counts).map(|f| (d.day, f.id)))
        .collect();
    let table = source.sport.slots();
    let row = |(slot, o): (String, &SourceOpponent)| {
        let group = group_of(&slot);
        let kind = table.starting(&o.slot).map(|s| table.player_kind(s));
        let cell = |(d, g): (usize, &Option<DayGame>)| {
            let g = g.as_ref()?;
            let state = match g.status {
                _ if past(d) && g.no_line() => CellState::Dnp,
                GameStatus::Final => CellState::Final,
                GameStatus::Live => CellState::Live,
                GameStatus::Scheduled if g.out => CellState::Out,
                GameStatus::Scheduled => CellState::Upcoming,
            };
            let opp = Some(opp_short(g.opp.as_deref())).filter(|o| !o.is_empty());
            let points = match state {
                CellState::Upcoming => Some(o.worth_in(g, kind)),
                CellState::Final | CellState::Live => g.fpts,
                _ => None,
            };
            Some(Cell { state, opp, points, counts: started.contains(&(d, o.id)) })
        };
        Row {
            group,
            player: Some(ShellPlayer {
                name: o.name.clone(),
                team: Some(o.team.clone()),
                pos: None,
                nba_id: o.nba_id,
                espn_id: Some(o.id),
                r#where: "opp".into(),
            }),
            days: o.games.iter().enumerate().map(cell).collect(),
            left: o.games.iter().filter(|g| to_play(g)).count(),
            worth: Some(o.avg),
            season: None,
            health: health(o.injury.as_deref()),
            reason: reason(&o.games),
            notes: Vec::new(),
            slot,
        }
    };
    players.into_iter().map(row).collect()
}
