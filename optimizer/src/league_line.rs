//! The streaming line on the league request ("Facts in Python, processing in Rust", step 2b): your
//! roster and the free agents priced from the engine in process (`fantasy::price`), then the line
//! worked out as `/v1/stream/line` works it out (`stream_line`).
//!
//! The backend's `optimizer_client.line_request` priced every player in Python (his value per game
//! at his chance to play each night his team plays) and sent the line its numbers. Here a day's
//! expected points are that night's engine line under the league's weights times the chance he
//! plays it, and a free agent's games that night's chance. The backend still sends what only it
//! knows about the line: each matchup's days and adds, the lineup's slots by ESPN id, who is
//! protected or on IR, who can play where, and when a waiver claim clears.

use chrono::Datelike;
use chrono::NaiveDate;
use fantasy::price::{Player, Priced};
use fantasy::request::LeagueRequest;
use fantasy::Refused;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::stream_line::{LineFreeAgent, LineMatchup, LinePlayer, LineRequest, MAX_LANES};

/// One matchup of the window: its days (consecutive, ascending) and the adds its lanes may use
/// (None: no limit).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct LineMatchupIn {
    pub days: Vec<NaiveDate>,
    #[serde(default)]
    pub adds: Option<i64>,
}

/// One of your players, as the line needs him beside the league request's row: the active slots he
/// may fill (ESPN ids), and whether he is locked or on IR.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct LinePlayerIn {
    pub espn_id: i64,
    pub eligible: Vec<i64>,
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub on_ir: bool,
}

/// A free agent a lane could take: his slots, and the first day he can hold a spot when waivers hold
/// him.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct LineFreeAgentIn {
    pub espn_id: i64,
    pub eligible: Vec<i64>,
    #[serde(default)]
    pub available_on: Option<NaiveDate>,
}

/// What the line needs beside the league: `players` are your roster's, in the request's order, and
/// `free_agents` the request's free agents, in its order.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct LineIn {
    pub matchups: Vec<LineMatchupIn>,
    /// (ESPN slot id, count) in the league's own order, which sets the order of the model's rows.
    pub slot_counts: Vec<(i64, i64)>,
    #[serde(default = "crate::stream_plan::default_rehold")]
    pub rehold_after: i64,
    #[serde(default)]
    pub max_lanes: Option<i64>,
    pub players: Vec<LinePlayerIn>,
    #[serde(default)]
    pub free_agents: Vec<LineFreeAgentIn>,
}

/// One of your players as the line's answer shows him.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ShownPlayer {
    pub espn_id: Option<i64>,
    /// His NBA id.
    pub player_id: Option<i64>,
    pub nba_team: Option<String>,
    pub per_game: f64,
    /// Whether the engine projects him.
    pub projected: bool,
}

fn bad<T>(message: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::new("LEAGUE_BAD_REQUEST", message))
}

/// Python's `date.toordinal()`: 0001-01-01 is day 1.
fn ordinal(d: NaiveDate) -> i64 {
    d.num_days_from_ce() as i64
}

/// His expected points on `day`: the night's value at its chance, when his team plays.
fn day_value(p: &Player, day: NaiveDate) -> f64 {
    p.night(day).map_or(0.0, |n| n.value * n.chance)
}

/// The line's request priced from the league, and your players as the answer shows them (his points
/// per game, NBA team, whether the engine projects him), in the roster's order.
pub fn line_request(
    req: &LeagueRequest,
    priced: &Priced,
    line: &LineIn,
) -> Result<(LineRequest, Vec<ShownPlayer>), Refused> {
    // The solver's lineup is basketball's slots (`lineup::is_active`), and its lanes hold one a game.
    if req.sport != Sport::Nba {
        return bad(format!("{} has no streaming line", req.sport.key()));
    }
    let Some(mine) = req.mine else {
        return bad("the line is worked out for your team: the league request names none");
    };
    let Some(roster) = priced.rosters.iter().find(|r| r.league_team_id == mine) else {
        return bad("your team isn't in the league request's rosters");
    };
    if line.players.len() != roster.players.len() {
        return bad("the line's players must be your roster's, one for one");
    }
    if line.free_agents.len() != priced.free_agents.len() {
        return bad("the line's free agents must be the league request's, one for one");
    }
    let same = |p: &Player, id: i64| p.espn_id == Some(id);
    if !roster.players.iter().zip(&line.players).all(|(p, l)| same(p, l.espn_id))
        || !priced.free_agents.iter().zip(&line.free_agents).all(|(p, l)| same(p, l.espn_id))
    {
        return bad("the line names a player by another ESPN id than the league request");
    }
    let window: Vec<NaiveDate> = line.matchups.iter().flat_map(|m| m.days.iter().copied()).collect();
    if window.iter().any(|&d| d < req.today) {
        return bad("the line's days start from the league request's today");
    }
    if window.windows(2).any(|w| w[1] <= w[0]) {
        return bad("the line's days must be ascending");
    }
    let mut matchups = Vec::new();
    let mut at = 0;
    for m in &line.matchups {
        matchups.push(LineMatchup { start: at, end: at + m.days.len(), adds: m.adds });
        at += m.days.len();
    }
    let players: Vec<LinePlayer> = roster
        .players
        .iter()
        .zip(&line.players)
        .map(|(p, l)| LinePlayer {
            player_id: l.espn_id,
            per_game: p.per_game,
            eligible: l.eligible.clone(),
            protected: l.protected,
            on_ir: l.on_ir,
            values: window.iter().map(|&d| day_value(p, d)).collect(),
        })
        .collect();
    let free_agents: Vec<LineFreeAgent> = priced
        .free_agents
        .iter()
        .zip(&line.free_agents)
        .map(|(p, l)| LineFreeAgent {
            player_id: l.espn_id,
            eligible: l.eligible.clone(),
            available_on: l.available_on.map(ordinal),
            values: window.iter().map(|&d| day_value(p, d)).collect(),
            games: window.iter().map(|&d| p.night(d).map_or(0.0, |n| n.chance)).collect(),
        })
        .collect();
    let shown = roster
        .players
        .iter()
        .map(|p| ShownPlayer {
            espn_id: p.espn_id,
            player_id: p.player_id,
            nba_team: p.team.clone(),
            per_game: p.per_game,
            projected: p.projected,
        })
        .collect();
    let request = LineRequest {
        days: window.iter().map(|&d| ordinal(d)).collect(),
        players,
        free_agents,
        matchups,
        slot_counts: line.slot_counts.clone(),
        rehold_after: line.rehold_after,
        max_lanes: line.max_lanes.unwrap_or(MAX_LANES),
        time_limit: None,
    };
    Ok((request, shown))
}
