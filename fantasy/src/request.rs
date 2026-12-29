//! The league request: what the backend alone can read about a league, sent as it is.
//!
//! The backend reads the league from ESPN (scoring, lineup slots, rosters with their ESPN slots and
//! statuses, standings, the matchups played and to come) and the day's facts it already reads for
//! the Week desk (the fantasy day, the games under way and how much of each is left, the live score
//! of the current matchup). It names players by NBA id where it knows one, translates the league's
//! scoring into the engine's stat keys, and sends the season calendar's week boundaries. It prices
//! nobody: a player the engine has no projection of plays no games. Only the recorded leagues in the
//! tests still send a value for one (`Fallback`).

use std::collections::BTreeMap;

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{PositionWeights, Sport};

use crate::scoring::check_positions;
use crate::Refused;

/// The season's runs, as the backend plays them.
pub const SIMULATIONS: usize = 10_000;
/// The most runs one request may ask for, so a call's work stays bounded.
pub const MAX_RUNS: usize = 50_000;
/// The most players one request may carry: every roster of a big league and its free agents.
pub const MAX_PLAYERS: usize = 2_000;
/// The most league teams one request may carry (ESPN and Yahoo leagues stop at 20).
pub const MAX_TEAMS: usize = 40;
/// The most roster slots a league may have, bench and IR included (each starting seat is priced).
pub const MAX_SLOTS: i64 = 64;
/// The highest matchup number a league may name, playoff rounds included (a season has about 25).
pub const MAX_MATCHUPS: i64 = 60;

fn default_runs() -> usize {
    SIMULATIONS
}

/// One week of the season calendar: its number, first day and length in lineup days (basketball's
/// All-Star week is longer; a football week is one, its Tuesday). Which teams play each day comes from
/// the model's schedule, not the calendar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WeekSpan {
    pub number: i64,
    pub start: NaiveDate,
    pub days: usize,
}

/// A team's record before the current matchup, as ESPN reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Standing {
    pub league_team_id: i64,
    pub team_name: String,
    pub rank: i64,
    pub wins: i64,
    pub losses: i64,
    pub ties: i64,
    pub points_for: f64,
    pub points_against: f64,
}

/// One matchup of the league's schedule: its teams and, once scored, their scores. The current
/// matchup carries the live score (ESPN's settled score plus tonight's so far) when the backend
/// could read it, else the settled score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Pairing {
    pub matchup: i64,
    pub home: i64,
    /// None: a bye.
    #[serde(default)]
    pub away: Option<i64>,
    #[serde(default)]
    pub home_score: Option<f64>,
    #[serde(default)]
    pub away_score: Option<f64>,
    /// `home`, `away` or `tie`, once final.
    #[serde(default)]
    pub winner: Option<String>,
}

/// What the backend values a player at when the engine has no projection of him: his stored-stats
/// points per game under the league's scoring, and his chance per game (0 when ESPN lists him OUT
/// or he hasn't played this season, else 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Fallback {
    pub value: f64,
    pub chance: f64,
    /// He hasn't played this season, so he plays no games until he does.
    #[serde(default)]
    pub unplayed: bool,
}

/// One player on a roster or among the free agents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlayerIn {
    pub name: String,
    #[serde(default)]
    pub espn_id: Option<i64>,
    /// NBA id: how the engine knows him.
    #[serde(default)]
    pub player_id: Option<i64>,
    /// His NBA team's tricode as ESPN lists it; the engine's own team wins where it has one.
    #[serde(default)]
    pub team: Option<String>,
    /// The ESPN lineup slots he can start in, by name.
    #[serde(default)]
    pub slots: Vec<String>,
    /// The ESPN lineup slot he is in now; None when not known (a free agent).
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub fallback: Option<Fallback>,
}

/// One team's roster.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RosterIn {
    pub league_team_id: i64,
    pub team_name: String,
    pub players: Vec<PlayerIn>,
}

/// One league, as the backend read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LeagueRequest {
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    /// The lineup day we are in (ESPN's, from 3 AM Eastern; in football the Tuesday the week opened on):
    /// the first day projected.
    pub today: NaiveDate,
    /// The league's points per stat, by the sport's stat keys (basketball's are the engine's, and
    /// `min`, `dd` and `td`).
    pub weights: BTreeMap<String, f64>,
    /// Points per stat for one position only, in place of `weights`' own; empty in most leagues.
    #[serde(default)]
    pub position_weights: PositionWeights,
    /// Every week of the season calendar.
    pub weeks: Vec<WeekSpan>,
    /// Matchup period -> the calendar weeks it is played over (a two-week playoff round is two).
    #[serde(default)]
    pub periods: BTreeMap<i64, Vec<i64>>,
    pub current_matchup: i64,
    pub regular_season_matchups: i64,
    pub playoff_teams: i64,
    /// The survivors of each playoff round are paired again by seed.
    #[serde(default)]
    pub reseed: bool,
    /// The league team that is the user's; None when the backend could not tell.
    #[serde(default)]
    pub mine: Option<i64>,
    /// ESPN slot name -> count, bench and IR included.
    pub roster_slots: BTreeMap<String, i64>,
    /// Each NBA team whose game today has started -> the share of it still to play (1 at the tip, 0
    /// once final). None: the current matchup's score is ESPN's settled one, and today counts whole.
    #[serde(default)]
    pub today_left: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    pub standings: Vec<Standing>,
    #[serde(default)]
    pub schedule: Vec<Pairing>,
    pub rosters: Vec<RosterIn>,
    /// The free agents read (values and moves price them too).
    #[serde(default)]
    pub free_agents: Vec<PlayerIn>,
    /// The seed of the season's runs: the same league on the same day plays the same runs.
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_runs")]
    pub runs: usize,
}

impl LeagueRequest {
    /// Every player, rosters in order and then the free agents.
    pub fn players(&self) -> impl Iterator<Item = &PlayerIn> {
        self.rosters.iter().flat_map(|r| r.players.iter()).chain(self.free_agents.iter())
    }
}

fn finite(x: f64, what: &str) -> Result<(), Refused> {
    if x.is_finite() {
        Ok(())
    } else {
        Err(Refused::new("LEAGUE_BAD_REQUEST", format!("{what} is not a number")))
    }
}

/// Refuses what the backend never sends, before any work. `stats` are the ones the league's sport lets
/// a weight be on (`sport::Source::stats`).
pub fn check(req: &LeagueRequest, stats: &[&str]) -> Result<(), Refused> {
    let bad = |m: String| Err(Refused::new("LEAGUE_BAD_REQUEST", m));
    if req.weeks.is_empty() {
        return bad("no calendar weeks".into());
    }
    if req.weeks.iter().any(|w| w.days == 0 || w.days > 31) {
        return bad("a calendar week must have 1 to 31 days".into());
    }
    if req.weeks.iter().any(|w| w.start.checked_add_days(chrono::Days::new(w.days as u64 - 1)).is_none()) {
        return bad("a calendar week ends past the last date there is".into());
    }
    if req.runs < 1 || req.runs > MAX_RUNS {
        return bad(format!("1 to {MAX_RUNS} runs"));
    }
    if req.rosters.len() > MAX_TEAMS {
        return bad(format!("at most {MAX_TEAMS} league teams"));
    }
    if req.roster_slots.values().fold(0i64, |total, &c| total.saturating_add(c.max(0))) > MAX_SLOTS {
        return bad(format!("at most {MAX_SLOTS} roster slots"));
    }
    let players = req.players().count();
    if players > MAX_PLAYERS {
        return bad(format!("at most {MAX_PLAYERS} players"));
    }
    check_positions(req.sport, &req.position_weights, "LEAGUE_BAD_REQUEST")?;
    for (stat, w) in req.weights.iter().chain(req.position_weights.values().flatten()) {
        if !stats.contains(&stat.as_str()) {
            return bad(format!("no stat named {stat}: weights take {}", stats.join(", ")));
        }
        finite(*w, &format!("the weight on {stat}"))?;
    }
    for p in req.players() {
        if let Some(f) = &p.fallback {
            finite(f.value, &format!("{}'s fallback value", p.name))?;
            finite(f.chance, &format!("{}'s fallback chance", p.name))?;
        }
    }
    for s in &req.standings {
        finite(s.points_for, "points for")?;
        finite(s.points_against, "points against")?;
    }
    for p in &req.schedule {
        for score in [p.home_score, p.away_score].into_iter().flatten() {
            finite(score, "a matchup score")?;
        }
    }
    for share in req.today_left.iter().flat_map(|m| m.values()) {
        finite(*share, "a game's share left")?;
    }
    let mut ids: Vec<i64> = req.rosters.iter().map(|r| r.league_team_id).collect();
    ids.sort();
    ids.dedup();
    if ids.len() != req.rosters.len() {
        return bad("a league team is in the rosters twice".into());
    }
    if req.regular_season_matchups < 1 || req.current_matchup < 1 {
        return bad("matchups are numbered from 1".into());
    }
    let numbered = [req.regular_season_matchups, req.current_matchup]
        .into_iter()
        .chain(req.periods.keys().copied())
        .chain(req.schedule.iter().map(|p| p.matchup));
    for m in numbered {
        if m > MAX_MATCHUPS {
            return bad(format!("matchups are numbered up to {MAX_MATCHUPS}"));
        }
    }
    // each league team plays once a matchup, so a game can't be counted twice
    let mut seen = std::collections::HashSet::new();
    for p in &req.schedule {
        for team in std::iter::once(p.home).chain(p.away) {
            if !seen.insert((p.matchup, team)) {
                return bad(format!("league team {team} plays twice in matchup {}", p.matchup));
            }
        }
    }
    Ok(())
}
