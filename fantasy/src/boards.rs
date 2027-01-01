//! The standard boards: where every player ranks for nobody's league in particular (step 3a of the
//! "Facts in Python, processing in Rust" plan; the backend's `services/valuation/daily.py`,
//! `standard.py` and the board pool of `DraftBoardService._fetch_inputs`, ported).
//!
//! "Standard" is what a room with no league gets: ESPN's default points weights or the standard
//! nine categories, twelve teams, thirteen rounds, ESPN's default fantasy-playoff weeks on the
//! season's calendar, and the default playoff weight. Two questions read it:
//!
//! - **The daily boards** (`daily`): both boards as of this morning, which the data platform
//!   stores in `nba.daily_rankings` beside ESPN's rank. The data platform sends the facts it holds
//!   (the preseason projection, this season's totals, each player's team, the morning's stored live
//!   projection, the calendar) and this module builds the pool the Draft lab would: in season every
//!   projection blended with this season's games, a player with no projection valued off this
//!   season alone once he has the games for it, and over that the morning's live projection, its
//!   line and its chance for each game left, a missed game played by a replacement. Before opening
//!   night the projection alone, a full season of games.
//! - **The editor's ranks** (`standard`): the projections editor's pool, as it holds it, on both
//!   boards.
//!
//! The live rows are the stored morning's (`cv_live`, or the analyst's `cv_live_shadow` pair), sent
//! by the data platform, rather than the engine's state: the board is built in the same call that
//! stores that morning, before the engine has rerun on it. Once the data platform stores the morning
//! the engine built to order (`engine::morning`, step 6a), they are the engine's own rows all the
//! same.
//!
//! Pure: the request is the only input, and the same request gives the same answer.

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{PositionWeights, Sport};

use crate::valuation::{
    check_categories, check_weights, not_plain, value_pool, Category, Format, LeagueModel, ProjectedPlayer, StatLine,
    TeamWeeks, Valued, Weights, DEFAULT_GAMES, DEFAULT_PLAYOFF_WEIGHT,
};
use crate::{round, Refused};

pub const STANDARD_LEAGUE_SIZE: i64 = 12;
pub const STANDARD_ROUNDS: i64 = 13;
/// The playoff weights a drafter can pick; anything else snaps to the nearest.
pub const PLAYOFF_WEIGHTS: [f64; 5] = [1.0, 1.5, 2.0, 3.0, 4.0];
/// The projection's weight in the blend, in games of this season (`draft_in_season`).
pub const SEASON_PRIOR_GAMES: i64 = 10;
/// A player nothing projects is valued off this season alone once his games outweigh a prior.
pub const SEASON_ONLY_MIN_GP: i64 = SEASON_PRIOR_GAMES;
/// What built a board, stored with every row: the live projection, the blend, the projection alone.
pub const MODEL_LIVE: &str = "three-part-1";
pub const MODEL_IN_SEASON: &str = "season-blend-1";
pub const MODEL_PRESEASON: &str = "projection-1";
/// ESPN's default playoffs when a league says nothing: two rounds of two weeks, ending a week before
/// the calendar does.
const DEFAULT_ROUNDS: i64 = 2;
const DEFAULT_ROUND_WEEKS: i64 = 2;
const DEFAULT_WEEKS_UNPLAYED: i64 = 1;
/// The most players one request may carry (a season's pool is about 600; the editor's 2,000).
pub const MAX_BOARD_PLAYERS: usize = 3_000;
/// The most calendar weeks a request may carry (a season has about 25).
pub const MAX_WEEKS: usize = 40;
/// The most categories a board values (ESPN's category leagues use up to a dozen or so).
pub const MAX_CATEGORIES: usize = 32;
/// The most points weights a board reads (a stat line carries 19 stats).
pub const MAX_WEIGHTS: usize = 64;

const BAD: &str = "BOARD_BAD_REQUEST";

// ---- the request -------------------------------------------------------------------------------

/// One fantasy week of the season calendar: its number, its first day, and the teams that play on each of its days
/// (the All-Star week is two weeks long). In baseball a team with two games on a day is named twice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarWeek {
    pub number: i64,
    pub start: NaiveDate,
    pub days: Vec<Vec<String>>,
}

/// The standard league's scoring, from cv-core's vocabulary (`scoring_vocab`).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "StandardScoring")]
pub struct Scoring {
    /// ESPN's default points weights, in cv-core's order: the points board, and the volume the
    /// category board seeds its cohort on.
    pub weights: Weights,
    /// The standard nine categories, each with the makes and attempts of a rate.
    pub categories: Vec<Category>,
    /// How many regular-season games one fantasy-playoff game counts as; snapped to the steps a
    /// drafter can pick. None is the default.
    #[serde(default)]
    pub playoff_weight: Option<f64>,
}

/// One player's preseason projection (`nba.player_projections`, source `cv`).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct ProjectionIn {
    pub player_id: i64,
    /// Per game, by canonical key.
    pub line: BTreeMap<String, f64>,
    #[serde(default)]
    pub projected_gp: Option<i64>,
    #[serde(default)]
    pub dd_rate: Option<f64>,
    #[serde(default)]
    pub td_rate: Option<f64>,
    /// The team of his last qualifying season (the board's stand-in where no profile says).
    #[serde(default)]
    pub team: Option<String>,
}

/// One player's season so far (his newest `nba.player_season_stats` row of the season).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct SeasonIn {
    pub player_id: i64,
    pub gp: i64,
    /// Season totals, by canonical key.
    pub totals: BTreeMap<String, f64>,
    /// Season fantasy points under the house weights (the stored `fpts`).
    #[serde(default)]
    pub fpts: f64,
    #[serde(default)]
    pub team: Option<String>,
}

/// One player's row of the morning's live projection, as stored.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct LiveRowIn {
    pub player_id: i64,
    /// The team the projection placed him on (`raw.team`).
    #[serde(default)]
    pub team: Option<String>,
    /// His line in a game he plays, per game.
    pub line: BTreeMap<String, f64>,
    /// `raw.timeline`: `[first day, last day, games, chance, minutes, usage]` per run of his team's
    /// games. Read leniently: an entry that can't be read is left out.
    #[serde(default)]
    pub timeline: serde_json::Value,
}

/// The morning's live projection.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct LiveIn {
    pub as_of: NaiveDate,
    pub rows: Vec<LiveRowIn>,
}

/// `POST /v1/boards/daily`: both standard boards, as the Draft lab would show them right now.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct DailyRequest {
    pub season: String,
    /// The fantasy day (ESPN's, 3 AM ET).
    pub today: NaiveDate,
    /// Whether today is in the regular season: games are then counted from today on, and this
    /// season's games fold into every line.
    pub in_season: bool,
    /// The whole season, every week, in order.
    pub calendar: Vec<CalendarWeek>,
    pub scoring: Scoring,
    pub projections: Vec<ProjectionIn>,
    #[serde(default)]
    pub season_rows: Vec<SeasonIn>,
    /// Where each player plays now (`nba.player_profiles`).
    #[serde(default)]
    pub current_team: BTreeMap<i64, Option<String>>,
    /// The freshest live projection (no older than two days); None prices the board on the blend.
    #[serde(default)]
    pub live: Option<LiveIn>,
}

/// One player as the projections editor holds him.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct StandardIn {
    pub player_id: i64,
    pub line: BTreeMap<String, f64>,
    /// Expected games; None is "nobody projects them" (valued at 65).
    #[serde(default)]
    pub games: Option<f64>,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub dd_rate: Option<f64>,
    #[serde(default)]
    pub td_rate: Option<f64>,
}

/// `POST /v1/boards/standard`: the editor's pool on both standard boards.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct StandardRequest {
    pub calendar: Vec<CalendarWeek>,
    pub scoring: Scoring,
    pub players: Vec<StandardIn>,
}

// ---- the answers -------------------------------------------------------------------------------

/// One player's place on one board.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "BoardPlace")]
pub struct Place {
    pub rank: usize,
    /// The per-game number the board shows: fantasy points, or the 9-cat index.
    pub value: f64,
    /// What the rank is ordered by.
    pub score: f64,
    /// The games he is expected to play from here.
    pub games: f64,
}

/// One player on both boards.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct BoardRow {
    pub player_id: i64,
    /// live | projection | season: where his line came from.
    pub line_source: String,
    pub team: Option<String>,
    /// Games played this season; None before opening night.
    pub season_gp: Option<i64>,
    pub points: Place,
    pub categories: Place,
}

/// How the pool was built.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PoolCounts")]
pub struct Counts {
    pub pool: usize,
    pub live: usize,
    pub blended: usize,
    pub season_only: usize,
}

/// The standard league's two boards, points and nine categories, as of today.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct DailyAnswer {
    pub season: String,
    /// The fantasy day games are counted from.
    pub as_of: NaiveDate,
    pub in_season: bool,
    pub model: String,
    /// The morning of the live projection behind the board; None on the blend.
    pub live_as_of: Option<NaiveDate>,
    pub prior_games: i64,
    pub league_size: i64,
    pub rounds: i64,
    pub playoff_weight: f64,
    pub playoff_weeks: Vec<i64>,
    pub counts: Counts,
    /// In points-board order.
    pub players: Vec<BoardRow>,
}

/// One projection's place in the standard league, both formats.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StandardRank {
    pub player_id: i64,
    pub points_rank: usize,
    pub points_value: f64,
    pub points_season: f64,
    pub category_rank: usize,
    pub category_value: f64,
    pub category_score: f64,
    /// Effective games in the standard league.
    pub games: f64,
}

/// Where each player sent ranks in the standard league, on both boards.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StandardAnswer {
    pub league_size: i64,
    pub rounds: i64,
    pub playoff_weight: f64,
    pub playoff_weeks: Vec<i64>,
    /// One per player sent, in the order sent.
    pub players: Vec<StandardRank>,
}

// ---- the calendar ------------------------------------------------------------------------------

/// The calendar as it is read: weeks in order, each day's teams a set.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Week {
    pub(crate) number: i64,
    pub(crate) start: NaiveDate,
    pub(crate) days: Vec<Vec<String>>,
}

/// The calendar as it was sent, in order. A team named twice on a day plays twice, in a sport that has such days.
pub(crate) fn calendar_of(weeks: &[CalendarWeek], sport: Sport) -> Result<Vec<Week>, Refused> {
    if weeks.len() > MAX_WEEKS {
        return Err(Refused::new(BAD, format!("a calendar of {} weeks is more than a season", weeks.len())));
    }
    let mut out: Vec<Week> = weeks
        .iter()
        .map(|w| Week {
            number: w.number,
            start: w.start,
            days: w
                .days
                .iter()
                .map(|teams| {
                    let mut day: Vec<String> = teams.iter().filter(|t| !t.is_empty()).cloned().collect();
                    day.sort();
                    if sport.is_default() {
                        day.dedup();
                    }
                    day
                })
                .collect(),
        })
        .collect();
    out.sort_by_key(|w| w.number);
    if out.windows(2).any(|p| p[0].number == p[1].number) {
        return Err(Refused::new(BAD, "the calendar names a week twice"));
    }
    if out.iter().any(|w| w.days.len() > 21) {
        return Err(Refused::new(BAD, "a calendar week is longer than three weeks"));
    }
    // every day of a week is its start plus an offset: the last one must be a date
    if out
        .iter()
        .any(|w| !w.days.is_empty() && w.start.checked_add_signed(Duration::days(w.days.len() as i64 - 1)).is_none())
    {
        return Err(Refused::new(BAD, "a calendar week runs past the last date there is"));
    }
    Ok(out)
}

/// The calendar from `first_day` on: a day before it is dropped, and a week already played keeps
/// its number with no days left, so week numbers still place the playoffs.
pub(crate) fn trimmed(weeks: &[Week], first_day: NaiveDate) -> Vec<Week> {
    weeks
        .iter()
        .map(|w| Week {
            number: w.number,
            start: w.start,
            days: w
                .days
                .iter()
                .enumerate()
                .filter(|(i, _)| w.start + Duration::days(*i as i64) >= first_day)
                .map(|(_, d)| d.clone())
                .collect(),
        })
        .collect()
}

/// Each team's games over `weeks`.
pub(crate) fn team_games(weeks: &[Week]) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    for w in weeks {
        for day in &w.days {
            for team in day {
                *out.entry(team.clone()).or_insert(0) += 1;
            }
        }
    }
    out
}

/// Each team's game days from `first_day` on, each with the number of its week. A team the
/// calendar carries keeps its entry when it has no days left, so it counts no games rather than
/// falling back to the timeline's own count (which is only for a team the calendar never names).
pub(crate) fn team_days(weeks: &[Week], first_day: NaiveDate) -> BTreeMap<String, Vec<(NaiveDate, i64)>> {
    let mut out: BTreeMap<String, Vec<(NaiveDate, i64)>> = BTreeMap::new();
    for w in weeks {
        for (i, teams) in w.days.iter().enumerate() {
            let day = w.start + Duration::days(i as i64);
            for team in teams {
                let on = out.entry(team.clone()).or_default();
                if day >= first_day {
                    on.push((day, w.number));
                }
            }
        }
    }
    out
}

/// ESPN's default playoff weeks on a calendar of `count` weeks (`playoffs.default_window`).
pub fn default_playoff_weeks(count: usize) -> Vec<i64> {
    let count = count as i64;
    let last = count - DEFAULT_WEEKS_UNPLAYED;
    let first = last - DEFAULT_ROUNDS * DEFAULT_ROUND_WEEKS + 1;
    if count <= 0 || first < 1 {
        return Vec::new();
    }
    (first..=last).collect()
}

/// Each team's games before, inside and after the playoff weeks, and the scored season's length in
/// 7-day weeks (`DraftBoardService._team_weeks`).
pub(crate) fn team_weeks(weeks: &[Week], playoff: &[i64]) -> (BTreeMap<String, TeamWeeks>, f64) {
    if weeks.is_empty() {
        return (BTreeMap::new(), 0.0);
    }
    let first = playoff.iter().min().copied();
    let last = playoff.iter().max().copied();
    let mut counts: BTreeMap<String, TeamWeeks> = BTreeMap::new();
    let mut scored_days = 0usize;
    for w in weeks {
        let bucket = match (first, last) {
            (Some(f), Some(l)) if w.number >= f => {
                if w.number <= l {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        };
        if bucket < 2 {
            scored_days += w.days.len();
        }
        for day in &w.days {
            for team in day {
                let t = counts.entry(team.clone()).or_default();
                match bucket {
                    0 => t.regular += 1,
                    1 => t.playoff += 1,
                    _ => t.after += 1,
                }
            }
        }
    }
    (counts, scored_days as f64 / 7.0)
}

/// A requested playoff weight snapped to the steps a drafter can pick (ties to the smaller).
pub fn playoff_weight_of(raw: Option<f64>) -> f64 {
    let Some(value) = raw.filter(|v| v.is_finite()) else {
        return DEFAULT_PLAYOFF_WEIGHT;
    };
    let mut best = PLAYOFF_WEIGHTS[0];
    for w in PLAYOFF_WEIGHTS {
        let (d, bd) = ((w - value).abs(), (best - value).abs());
        if d < bd || (d == bd && w < best) {
            best = w;
        }
    }
    best
}

// ---- the live projection -----------------------------------------------------------------------

/// A stretch of his team's games he is expected to play alike.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Run {
    first: NaiveDate,
    last: NaiveDate,
    games: i64,
    chance: f64,
}

fn date_of(v: &serde_json::Value) -> Option<NaiveDate> {
    v.as_str().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

pub(crate) fn int_of(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
        }
        serde_json::Value::String(s) => s.trim().parse().ok(),
        serde_json::Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn float_of(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        serde_json::Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// A stored timeline as runs, oldest first (`live_projection.parse_timeline`).
pub(crate) fn timeline_of(raw: &serde_json::Value) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for entry in raw.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let Some(parts) = entry.as_array() else { continue };
        let read = || -> Option<Run> {
            let first = date_of(parts.first()?)?;
            let last = date_of(parts.get(1)?)?;
            let games = int_of(parts.get(2)?)?;
            let chance = float_of(parts.get(3)?)?;
            Some(Run { first, last, games, chance })
        };
        let Some(run) = read() else { continue };
        if run.last < run.first || run.games <= 0 || run.chance.is_nan() {
            continue;
        }
        runs.push(Run { chance: run.chance.clamp(0.0, 1.0), ..run });
    }
    runs.sort_by_key(|r| r.first);
    runs
}

/// The chance he plays a game on `day`: the run it falls in, the nearest earlier one for a day no
/// run covers, the first for a day before them all.
fn chance_on(timeline: &[Run], day: NaiveDate) -> f64 {
    let mut chosen = None;
    for run in timeline {
        if run.first > day {
            break;
        }
        chosen = Some(run);
    }
    chosen.or(timeline.first()).map_or(0.0, |r| r.chance)
}

/// His expected games in each fantasy week over his team's game days.
pub(crate) fn games_by_week(timeline: &[Run], days: &[(NaiveDate, i64)]) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    if timeline.is_empty() {
        return out;
    }
    for (day, week) in days {
        *out.entry(*week).or_insert(0.0) += chance_on(timeline, *day);
    }
    out
}

/// His expected games from `first_day` on by the timeline's own count, for a team the calendar
/// doesn't carry: a run under way counted by the share of its days left.
pub(crate) fn games_from(timeline: &[Run], first_day: NaiveDate) -> f64 {
    let mut total = 0.0;
    for run in timeline {
        if run.last < first_day {
            continue;
        }
        let span = (run.last - run.first).num_days() + 1;
        let left = (run.last - run.first.max(first_day)).num_days() + 1;
        total += run.chance * run.games as f64 * left as f64 / span as f64;
    }
    total
}

/// A live player's games before, inside and after the playoff weeks; None when the projection
/// didn't place them by week (the valuation then spreads them evenly).
pub(crate) fn phase_games(by_week: &BTreeMap<i64, f64>, playoff: &[i64]) -> Option<(f64, f64, f64)> {
    if by_week.is_empty() {
        return None;
    }
    let first = playoff.iter().min().copied();
    let last = playoff.iter().max().copied();
    let mut phases = [0.0; 3];
    for (week, games) in by_week {
        let bucket = match (first, last) {
            (Some(f), Some(l)) if *week >= f => {
                if *week <= l {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        };
        phases[bucket] += games;
    }
    Some((phases[0], phases[1], phases[2]))
}

// ---- the pool ----------------------------------------------------------------------------------

/// One player in the board's pool.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub(crate) id: i64,
    pub(crate) line: StatLine,
    pub(crate) fpts_avg: f64,
    pub(crate) team: Option<String>,
    pub(crate) source: &'static str,
}

pub(crate) fn named(team: &Option<String>) -> Option<String> {
    team.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

pub(crate) fn check_line(id: i64, line: &BTreeMap<String, f64>) -> Result<(), Refused> {
    if let Some((k, _)) = line.iter().find(|(_, v)| !v.is_finite()) {
        return Err(Refused::new(BAD, format!("player {id}'s {k:?} is not a number")));
    }
    Ok(())
}

/// A stored row's line: the stats a stat table carries, one game (`StatLine.from_row`).
pub(crate) fn row_line(map: &BTreeMap<String, f64>) -> StatLine {
    const ROW_KEYS: [&str; 13] =
        ["pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta", "min"];
    let mut line = StatLine::default();
    for key in ROW_KEYS {
        if let Some(v) = map.get(key) {
            line.set(key, *v);
        }
    }
    line.set("gp", 1.0);
    line
}

/// Fantasy points per game under `weights`, as `PointsScoring.score` adds them (Python's `sum`).
pub(crate) fn points_of(line: &StatLine, weights: &Weights) -> f64 {
    engine::pyfloat::sum(weights.iter().filter(|(_, w)| *w != 0.0).map(|(k, w)| w * line.get(k)))
}

/// `prior` with this season's per-game line folded in by games played (`blend_line`).
pub(crate) fn blend(prior: &Row, season: &Row, gp: i64) -> Row {
    let n = gp.max(0);
    if n <= 0 {
        return prior.clone();
    }
    let w = n as f64 / (n as f64 + SEASON_PRIOR_GAMES as f64);
    let mut line = prior.line.scaled(1.0 - w).plus(&season.line.scaled(w));
    line.set("gp", 1.0);
    Row {
        id: prior.id,
        line,
        fpts_avg: round((1.0 - w) * prior.fpts_avg + w * season.fpts_avg, 2),
        team: season.team.clone().or_else(|| prior.team.clone()),
        source: prior.source,
    }
}

/// His expected games from here off a full season's share (`draft_in_season.games_left`).
pub(crate) fn share_left(
    projected: Option<i64>,
    team: Option<&String>,
    full: &BTreeMap<String, i64>,
    left: &BTreeMap<String, i64>,
) -> f64 {
    let games = match projected {
        Some(g) if g != 0 => g as f64,
        _ => DEFAULT_GAMES,
    };
    let fraction = match team.and_then(|t| full.get(t).filter(|n| **n != 0).map(|n| (t, *n))) {
        Some((t, n)) => *left.get(t).unwrap_or(&0) as f64 / n as f64,
        None if !full.is_empty() => {
            let l: i64 = full.keys().map(|t| *left.get(t).unwrap_or(&0)).sum();
            let f: i64 = full.values().sum();
            l as f64 / f as f64
        }
        None => return games,
    };
    round(games * fraction, 2)
}

/// Everything both boards value.
struct Pool {
    players: Vec<ProjectedPlayer>,
    rows: Vec<Row>,
    model: LeagueModel,
    playoff: Vec<i64>,
    season_gp: Option<BTreeMap<i64, i64>>,
    counts: Counts,
    current_team: BTreeMap<i64, String>,
}

fn check_scoring(scoring: &Scoring) -> Result<(), Refused> {
    if scoring.categories.len() > MAX_CATEGORIES {
        return Err(Refused::new(
            BAD,
            format!("{} categories is more than a board values (at most {MAX_CATEGORIES})", scoring.categories.len()),
        ));
    }
    if scoring.weights.len() > MAX_WEIGHTS {
        return Err(Refused::new(
            BAD,
            format!("{} points weights is more than a board reads (at most {MAX_WEIGHTS})", scoring.weights.len()),
        ));
    }
    check_weights(Sport::Nba, &scoring.weights)?;
    check_categories(Sport::Nba, &scoring.categories)?;
    if let Some(why) = scoring.categories.iter().find_map(not_plain) {
        return Err(Refused::new(BAD, why));
    }
    if scoring.categories.is_empty() {
        return Err(Refused::new(BAD, "the category board needs its categories"));
    }
    if scoring.weights.iter().any(|(_, w)| !w.is_finite()) {
        return Err(Refused::new(BAD, "a points weight is not a number"));
    }
    Ok(())
}

fn model_of(scoring: &Scoring, weeks: &[Week], playoff: &[i64], playoff_weight: f64, fill_missed: bool) -> LeagueModel {
    let (team_weeks, counted_weeks) = team_weeks(weeks, playoff);
    LeagueModel {
        sport: Sport::Nba,
        format: Format::Points,
        categories: Vec::new(),
        point_weights: scoring.weights.clone(),
        position_weights: PositionWeights::new(),
        spots: Vec::new(),
        league_size: STANDARD_LEAGUE_SIZE,
        roster_size: STANDARD_ROUNDS,
        counted_weeks,
        team_weeks,
        playoff_weight,
        fill_missed,
    }
}

/// One board: a player id -> (rank, valuation).
type Board = BTreeMap<i64, (usize, Valued)>;

/// The two boards over one pool, points then categories.
fn rank_both(
    players: &[ProjectedPlayer],
    model: &LeagueModel,
    categories: &[Category],
) -> Result<(Board, Board), Refused> {
    let points = value_pool(players, model);
    let cat_model = LeagueModel { format: Format::Categories, categories: categories.to_vec(), ..model.clone() };
    let cats = value_pool(players, &cat_model);
    for v in points.iter().chain(&cats) {
        if !finite(v) {
            return Err(Refused::new(
                BAD,
                format!("player {}'s value is not a number (lines or weights too large)", v.id),
            ));
        }
    }
    let index = |board: Vec<Valued>| board.into_iter().enumerate().map(|(i, v)| (v.id, (i + 1, v))).collect();
    Ok((index(points), index(cats)))
}

/// Every number a board would send for `v` is a number (a line or weight near f64's limit can
/// overflow in a product).
pub(crate) fn finite(v: &Valued) -> bool {
    let all = [v.value, v.season_value, v.games, v.expected_games, v.share];
    all.iter().all(|x| x.is_finite())
        && v.z_sum.is_none_or(f64::is_finite)
        && v.z.as_ref().is_none_or(|z| z.values().all(|x| x.is_finite()))
        && v.cats.as_ref().is_none_or(|c| c.values().flatten().all(|x| x.is_finite()))
}

fn daily_pool(req: &DailyRequest) -> Result<Pool, Refused> {
    check_scoring(&req.scoring)?;
    let total = req.projections.len() + req.season_rows.len() + req.live.as_ref().map_or(0, |l| l.rows.len());
    if total > MAX_BOARD_PLAYERS * 2 {
        return Err(Refused::new(BAD, format!("{total} rows is more than a board reads")));
    }
    let calendar = calendar_of(&req.calendar, Sport::Nba)?;
    let weights = &req.scoring.weights;
    let current_team: BTreeMap<i64, String> =
        req.current_team.iter().filter_map(|(id, t)| named(t).map(|t| (*id, t))).collect();

    // the preseason projection: one row per player, the last one sent for a player sent twice
    let mut order: Vec<i64> = Vec::new();
    let mut pool: BTreeMap<i64, Row> = BTreeMap::new();
    let mut projected_gp: BTreeMap<i64, Option<i64>> = BTreeMap::new();
    let mut rates: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    for p in &req.projections {
        check_line(p.player_id, &p.line)?;
        let line = row_line(&p.line);
        if !pool.contains_key(&p.player_id) {
            order.push(p.player_id);
        }
        pool.insert(
            p.player_id,
            Row {
                id: p.player_id,
                fpts_avg: round(points_of(&line, weights), 1),
                line,
                team: named(&p.team),
                source: "projection",
            },
        );
        projected_gp.insert(p.player_id, p.projected_gp);
        if p.dd_rate.is_some() || p.td_rate.is_some() {
            rates.insert(p.player_id, (p.dd_rate.unwrap_or(0.0), p.td_rate.unwrap_or(0.0)));
        } else {
            rates.remove(&p.player_id);
        }
    }

    let mut counts = Counts::default();
    let first_day = req.in_season.then_some(req.today);
    let mut season_gp: Option<BTreeMap<i64, i64>> = None;
    let mut week_games: BTreeMap<i64, BTreeMap<i64, f64>> = BTreeMap::new();
    let mut games_left: BTreeMap<i64, f64> = BTreeMap::new();

    if let Some(first_day) = first_day {
        // this season's games folded into every line
        let mut gp_of = BTreeMap::new();
        for s in &req.season_rows {
            check_line(s.player_id, &s.totals)?;
            if s.gp < 1 {
                continue;
            }
            let gp = s.gp as f64;
            let mut line = row_line(&s.totals).scaled(1.0 / gp);
            line.set("gp", 1.0);
            let season =
                Row { id: s.player_id, line, fpts_avg: round(s.fpts / gp, 2), team: named(&s.team), source: "season" };
            gp_of.insert(s.player_id, s.gp);
            match pool.get(&s.player_id) {
                Some(prior) => {
                    let blended = blend(prior, &season, s.gp);
                    pool.insert(s.player_id, blended);
                    counts.blended += 1;
                }
                None if s.gp >= SEASON_ONLY_MIN_GP => {
                    order.push(s.player_id);
                    pool.insert(s.player_id, season);
                    counts.season_only += 1;
                }
                None => {}
            }
        }
        season_gp = Some(gp_of);

        // then the morning's live projection over it: its line and its games, for every player it carries
        if let Some(live) = req.live.as_ref().filter(|_| !calendar.is_empty()) {
            let days = team_days(&calendar, first_day);
            // one row per player, the last one sent for a player sent twice
            let mut last: BTreeMap<i64, &LiveRowIn> = BTreeMap::new();
            let mut live_order: Vec<i64> = Vec::new();
            for r in &live.rows {
                check_line(r.player_id, &r.line)?;
                if last.insert(r.player_id, r).is_none() {
                    live_order.push(r.player_id);
                }
            }
            for r in live_order.iter().map(|id| last[id]) {
                let timeline = timeline_of(&r.timeline);
                let team = named(&r.team);
                let (by_week, games) = match team.as_ref().and_then(|t| days.get(t)) {
                    Some(on) => {
                        let by_week = games_by_week(&timeline, on);
                        let games = engine::pyfloat::sum(by_week.values().copied());
                        (by_week, games)
                    }
                    None => (BTreeMap::new(), games_from(&timeline, first_day)),
                };
                let line = row_line(&r.line);
                let fpts_avg = round(points_of(&line, weights), 1);
                match pool.get_mut(&r.player_id) {
                    Some(had) => {
                        had.line = line;
                        had.fpts_avg = fpts_avg;
                        had.team = team.or_else(|| had.team.clone());
                        had.source = "live";
                    }
                    None => {
                        order.push(r.player_id);
                        pool.insert(r.player_id, Row { id: r.player_id, line, fpts_avg, team, source: "live" });
                    }
                }
                games_left.insert(r.player_id, round(games, 2));
                week_games.insert(r.player_id, by_week);
            }
            counts.live = week_games.len();
        }
    }

    // the calendar the board counts on: what is left of it in season
    let weeks = match first_day {
        Some(day) => trimmed(&calendar, day),
        None => calendar.clone(),
    };
    let playoff = if weeks.is_empty() { Vec::new() } else { default_playoff_weeks(weeks.len()) };
    if let Some(_day) = first_day {
        let full = team_games(&calendar);
        let left = team_games(&weeks);
        for id in &order {
            let row = &pool[id];
            if games_left.contains_key(id) {
                continue;
            }
            let team = current_team.get(id).or(row.team.as_ref());
            let projected = projected_gp.get(id).copied().flatten();
            games_left.insert(*id, share_left(projected, team, &full, &left));
        }
    }

    let fill_missed = !week_games.is_empty();
    let model = model_of(&req.scoring, &weeks, &playoff, playoff_weight_of(req.scoring.playoff_weight), fill_missed);
    let rows: Vec<Row> = order.iter().map(|id| pool[id].clone()).collect();
    let players = rows
        .iter()
        .map(|row| {
            let by_week = week_games.get(&row.id);
            let placed = by_week.is_some_and(|w| !w.is_empty());
            let games = match first_day {
                Some(_) => games_left.get(&row.id).copied(),
                None => projected_gp.get(&row.id).copied().flatten().filter(|g| *g != 0).map(|g| g as f64),
            };
            let team = if placed && row.team.is_some() {
                row.team.clone()
            } else {
                current_team.get(&row.id).cloned().or_else(|| row.team.clone())
            };
            let (dd, td) = rates.get(&row.id).map_or((None, None), |(d, t)| (Some(*d), Some(*t)));
            ProjectedPlayer {
                id: row.id,
                kind: 0,
                position: None,
                line: row.line.clone(),
                fpts_avg: row.fpts_avg,
                games,
                team,
                dd_rate: dd,
                td_rate: td,
                phase_games: by_week.and_then(|w| phase_games(w, &playoff)),
            }
        })
        .collect();
    counts.pool = rows.len();
    Ok(Pool { players, rows, model, playoff, season_gp, counts, current_team })
}

fn place(rank: usize, v: &Valued, score: f64) -> Place {
    Place { rank, value: v.value, score, games: round(v.expected_games, 2) }
}

/// Both standard boards for the day (`daily_boards.build`).
pub fn daily(req: &DailyRequest) -> Result<DailyAnswer, Refused> {
    let pool = daily_pool(req)?;
    let (points, cats) = rank_both(&pool.players, &pool.model, &req.scoring.categories)?;
    let mut players: Vec<BoardRow> = pool
        .rows
        .iter()
        .map(|row| {
            let (p_rank, by_points) = &points[&row.id];
            let (c_rank, by_cats) = &cats[&row.id];
            BoardRow {
                player_id: row.id,
                line_source: row.source.to_string(),
                team: pool.current_team.get(&row.id).cloned().or_else(|| row.team.clone()),
                season_gp: pool.season_gp.as_ref().map(|g| *g.get(&row.id).unwrap_or(&0)),
                points: place(*p_rank, by_points, by_points.season_value),
                categories: place(*c_rank, by_cats, by_cats.z_sum.unwrap_or(0.0)),
            }
        })
        .collect();
    players.sort_by_key(|p| p.points.rank);
    let live_as_of = if pool.counts.live > 0 { req.live.as_ref().map(|l| l.as_of) } else { None };
    let model = match (req.in_season, live_as_of) {
        (true, Some(_)) => MODEL_LIVE,
        (true, None) => MODEL_IN_SEASON,
        (false, _) => MODEL_PRESEASON,
    };
    Ok(DailyAnswer {
        season: req.season.clone(),
        as_of: req.today,
        in_season: req.in_season,
        model: model.to_string(),
        live_as_of,
        prior_games: SEASON_PRIOR_GAMES,
        league_size: STANDARD_LEAGUE_SIZE,
        rounds: STANDARD_ROUNDS,
        playoff_weight: pool.model.playoff_weight,
        playoff_weeks: pool.playoff,
        counts: pool.counts,
        players,
    })
}

/// The editor's pool on both standard boards (`standard.standard_ranks`): one entry per player
/// sent, in the order sent; a player sent twice keeps his last line.
pub fn standard(req: &StandardRequest) -> Result<StandardAnswer, Refused> {
    check_scoring(&req.scoring)?;
    if req.players.len() > MAX_BOARD_PLAYERS {
        return Err(Refused::new(BAD, format!("{} players is more than a board reads", req.players.len())));
    }
    let calendar = calendar_of(&req.calendar, Sport::Nba)?;
    let weights = &req.scoring.weights;
    let mut order: Vec<i64> = Vec::new();
    let mut by_id: BTreeMap<i64, ProjectedPlayer> = BTreeMap::new();
    for p in &req.players {
        check_line(p.player_id, &p.line)?;
        if let Some(g) = p.games.filter(|g| !g.is_finite() || *g < 0.0) {
            return Err(Refused::new(BAD, format!("player {} is projected {g} games", p.player_id)));
        }
        // every stat the line names (`StatLine.from_dict`), games rounded to whole games
        let line = StatLine::from_map(&p.line);
        let gp = p.games.map_or(0, engine::pyfloat::round_int);
        let rated = p.dd_rate.is_some() || p.td_rate.is_some();
        if !by_id.contains_key(&p.player_id) {
            order.push(p.player_id);
        }
        by_id.insert(
            p.player_id,
            ProjectedPlayer {
                id: p.player_id,
                kind: 0,
                position: None,
                fpts_avg: round(points_of(&line, weights), 1),
                line,
                games: (gp != 0).then_some(gp as f64),
                team: named(&p.team),
                dd_rate: rated.then(|| p.dd_rate.unwrap_or(0.0)),
                td_rate: rated.then(|| p.td_rate.unwrap_or(0.0)),
                phase_games: None,
            },
        );
    }
    let players: Vec<ProjectedPlayer> = order.iter().map(|id| by_id[id].clone()).collect();
    let playoff = if calendar.is_empty() { Vec::new() } else { default_playoff_weeks(calendar.len()) };
    let model = model_of(&req.scoring, &calendar, &playoff, playoff_weight_of(req.scoring.playoff_weight), false);
    let (points, cats) = rank_both(&players, &model, &req.scoring.categories)?;
    let ranks = req
        .players
        .iter()
        .map(|p| {
            let (p_rank, by_points) = &points[&p.player_id];
            let (c_rank, by_cats) = &cats[&p.player_id];
            StandardRank {
                player_id: p.player_id,
                points_rank: *p_rank,
                points_value: by_points.value,
                points_season: by_points.season_value,
                category_rank: *c_rank,
                category_value: by_cats.value,
                category_score: by_cats.z_sum.unwrap_or(0.0),
                games: by_points.games,
            }
        })
        .collect();
    Ok(StandardAnswer {
        league_size: STANDARD_LEAGUE_SIZE,
        rounds: STANDARD_ROUNDS,
        playoff_weight: model.playoff_weight,
        playoff_weeks: playoff,
        players: ranks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn default_window_ends_a_week_before_the_calendar() {
        assert_eq!(default_playoff_weeks(24), vec![20, 21, 22, 23]);
        assert_eq!(default_playoff_weeks(4), Vec::<i64>::new());
        assert_eq!(default_playoff_weeks(5), vec![1, 2, 3, 4]);
    }

    #[test]
    fn playoff_weight_snaps_to_a_step() {
        assert_eq!(playoff_weight_of(None), 2.0);
        assert_eq!(playoff_weight_of(Some(2.4)), 2.0);
        assert_eq!(playoff_weight_of(Some(2.5)), 2.0);
        assert_eq!(playoff_weight_of(Some(3.6)), 4.0);
        assert_eq!(playoff_weight_of(Some(1.25)), 1.0);
    }

    #[test]
    fn timeline_reads_what_it_can() {
        let raw = serde_json::json!([
            ["2026-12-20", "2026-12-31", 5, 1.5, 30.0, 1.0],
            ["2026-12-11", "2026-12-19", 4, 0.5],
            ["bad", "2026-12-19", 4, 0.5],
            ["2026-12-11", "2026-12-10", 4, 0.5],
            ["2026-12-11", "2026-12-19", 0, 0.5],
            "nope"
        ]);
        let runs = timeline_of(&raw);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].first, d("2026-12-11"));
        assert_eq!(runs[1].chance, 1.0);
        // a day before every run takes the first; one past them all the last
        assert_eq!(chance_on(&runs, d("2026-12-01")), 0.5);
        assert_eq!(chance_on(&runs, d("2027-01-15")), 1.0);
        // a run under way counts the share of its days left
        assert!((games_from(&runs, d("2026-12-15")) - (0.5 * 4.0 * 5.0 / 9.0 + 5.0)).abs() < 1e-12);
    }

    #[test]
    fn games_left_is_a_share_of_what_his_team_has_left() {
        let full = BTreeMap::from([("AAA".to_string(), 80), ("BBB".to_string(), 82)]);
        let left = BTreeMap::from([("AAA".to_string(), 40), ("BBB".to_string(), 41)]);
        let aaa = "AAA".to_string();
        assert_eq!(share_left(Some(60), Some(&aaa), &full, &left), 30.0);
        // nothing projects him: a healthy season's share
        assert_eq!(share_left(None, Some(&aaa), &full, &left), 32.5);
        // a team the calendar doesn't know: the league's share
        let zzz = "ZZZ".to_string();
        assert_eq!(share_left(Some(82), Some(&zzz), &full, &left), 41.0);
    }

    fn standard_of(calendar: serde_json::Value, categories: usize, lines: &[(f64, f64)]) -> StandardRequest {
        let cats: Vec<_> = (0..categories).map(|_| serde_json::json!({"key": "pts"})).collect();
        let players: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, (pts, reb))| serde_json::json!({"player_id": i + 1, "line": {"pts": pts, "reb": reb}, "games": 60.0, "team": "AAA"}))
            .collect();
        serde_json::from_value(serde_json::json!({
            "calendar": calendar,
            "scoring": {"weights": [["pts", 2.0], ["reb", -2.0]], "categories": cats},
            "players": players,
        }))
        .unwrap()
    }

    fn week_at(start: &str) -> serde_json::Value {
        serde_json::json!([{"number": 1, "start": start, "days": [["AAA"], ["AAA"]]}])
    }

    #[test]
    fn a_week_past_the_last_date_is_refused() {
        let at_end = NaiveDate::MAX.format("%Y-%m-%d").to_string();
        let err = standard(&standard_of(week_at(&at_end), 1, &[(20.0, 5.0), (10.0, 5.0)])).unwrap_err();
        assert_eq!(err.code, BAD);
        assert!(err.message.contains("last date"), "{}", err.message);
        assert!(standard(&standard_of(week_at("2026-12-07"), 1, &[(20.0, 5.0), (10.0, 5.0)])).is_ok());
    }

    #[test]
    fn a_wider_scoring_than_a_board_values_is_refused() {
        let cal = week_at("2026-12-07");
        assert!(standard(&standard_of(cal.clone(), MAX_CATEGORIES, &[(20.0, 5.0), (10.0, 5.0)])).is_ok());
        let err = standard(&standard_of(cal, MAX_CATEGORIES + 1, &[(20.0, 5.0), (10.0, 5.0)])).unwrap_err();
        assert_eq!(err.code, BAD);
        assert!(err.message.contains("categories"), "{}", err.message);
    }

    #[test]
    fn a_rate_a_board_would_read_half_of_is_refused() {
        let mut req = standard_of(week_at("2026-12-07"), 1, &[(20.0, 5.0), (10.0, 5.0)]);
        let fg = Category::rate("fg_pct", true, "fgm", "fga", 1.0);
        req.scoring.categories = vec![fg.clone()];
        assert!(standard(&req).is_ok());
        let ft = crate::valuation::Ratio { numerator: "ftm".into(), denominator: "fta".into(), per: 1.0 };
        for rate in [Category { plus: Some(ft), ..fg.clone() }, Category { per: 100.0, ..fg }] {
            req.scoring.categories = vec![rate];
            let err = standard(&req).unwrap_err();
            assert_eq!(err.code, BAD);
            assert!(err.message.contains("makes over attempts"), "{}", err.message);
        }
    }

    #[test]
    fn a_value_that_overflows_is_refused_not_a_panic() {
        // 2 x 1e308 and -2 x 1e308 overflow both ways: the points come out as no number
        let err = standard(&standard_of(week_at("2026-12-07"), 1, &[(1e308, 1e308), (10.0, 5.0)])).unwrap_err();
        assert_eq!(err.code, BAD);
        assert!(err.message.contains("not a number"), "{}", err.message);
    }

    #[test]
    fn a_large_pool_with_values_that_overflow_is_refused_not_a_panic() {
        // Many no-number values among many numbers: every sort on the way must stay a total
        // order (Rust's sorts may panic on one that is not), and the board is then refused
        let lines: Vec<(f64, f64)> = (0..400)
            .map(|i| if i % 3 == 0 { (1e308, 1e308) } else { (10.0 + (i % 37) as f64, (i % 11) as f64) })
            .collect();
        for categories in [1, 9] {
            let err = standard(&standard_of(week_at("2026-12-07"), categories, &lines)).unwrap_err();
            assert_eq!(err.code, BAD);
        }
    }

    #[test]
    fn a_team_with_no_games_left_counts_none() {
        let week = CalendarWeek {
            number: 1,
            start: d("2026-12-07"),
            days: vec![vec!["AAA".into(), "BBB".into()], vec!["BBB".into()]],
        };
        let weeks = calendar_of(&[week], Sport::Nba).unwrap();
        let days = team_days(&weeks, d("2026-12-08"));
        // AAA played on the 7th only: it stays on the calendar with nothing left
        assert_eq!(days.get("AAA"), Some(&Vec::new()));
        assert_eq!(days.get("BBB"), Some(&vec![(d("2026-12-08"), 1)]));
        assert_eq!(days.get("ZZZ"), None);
    }
}
