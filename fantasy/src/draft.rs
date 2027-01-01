//! The Draft lab's board: every draftable player valued the way one league scores, and the best
//! picks for one roster with every term of the score shown (step 5a of the "Facts in Python,
//! processing in Rust" plan; the backend's `DraftBoardService._build_board` with the pool work of
//! its `_fetch_inputs`, `draft_in_season` and `live_projection.apply`, ported).
//!
//! The backend sends what only it can read (`DraftRequest`): the league's scoring and lineup, the
//! pool before this season's games (a projection where one exists, each player's last season
//! otherwise), this season's rows, ESPN's market facts, the calendar and the room (who is drafted,
//! by which seat, whose pick is next). This module works out every number the Draft lab shows:
//!
//! - **The pool.** Before opening night, the lines as sent over a full season of games. In season
//!   (`first_day`), every line blended with this season's games, a player nothing projects valued
//!   off this season alone once he has the games, and over that the live projection: its line and
//!   its chance for each game left, a missed game played by a replacement. The live projection is
//!   the pricing engine's own state, read in process by the route (`live_from`).
//!   **Another sport's** is its own model's, read the same way: a line and the games of it for the rest of the
//!   season (`sport::Source::seasons`). Nothing is sent of its players but ESPN's market facts.
//! - **The ladder** (`valuation`): the league's format, its categories or weights, its size, when
//!   each team plays against the league's playoff weeks (`playoffs`), and the drafter's playoff
//!   weight. Where no slot takes everybody, as in baseball, the board goes by what each player is worth over the last
//!   starter at his position (`scarcity`), since a season of a catcher and one of a first baseman are not the same.
//! - **Fit** (`fit`): in a category league, what each player is worth to this roster.
//! - **The room score**: value over replacement + punts + injury + congestion (`congestion`), one
//!   currency, each term returned beside the score. It orders the pick cards and the "my team"
//!   board.
//! - **The cards**: the five best picks, each term with the sentence the room shows.
//! - **My roster** (`draft_lineup`): my players in the league's slots, what is open, the caps.
//!
//! The backend lays the answer out in rows (names, ESPN ids, the stored boards' moves) and sorts
//! them. Pure: the request and the live rows are the only inputs.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sport::{PositionWeights, SeasonLine, Sport};

use crate::boards::{
    blend, calendar_of, check_line, finite, games_by_week, games_from, named, phase_games, playoff_weight_of,
    points_of, row_line, share_left, team_days, team_games, team_weeks, timeline_of, trimmed, CalendarWeek, Row, Week,
    MAX_BOARD_PLAYERS, MAX_CATEGORIES, MAX_WEIGHTS, MODEL_IN_SEASON, MODEL_LIVE, PLAYOFF_WEIGHTS, SEASON_ONLY_MIN_GP,
    SEASON_PRIOR_GAMES,
};
use crate::congestion::{self, active_slots};
use crate::draft_lineup::{self, Drafted, Lineup, Who, ESPN_POSITIONS};
use crate::fit::{build_fit_model, draftable_tier_size, FitModel, Need, Scores};
use crate::playoffs::{playoff_schedule, playoff_window, Schedule};
use crate::scarcity::{self, Levels, One};
use crate::scoring::{check_positions, CATEGORY_VALUE_SCALE};
use crate::valuation::{
    category_index, check_categories, check_weights, is_one, one, value_pool, Category, Format, LeagueModel,
    ProjectedPlayer, Ratio, StatLine, Valued, Weights, DEFAULT_GAMES, DEFAULT_LEAGUE_SIZE, DEFAULT_ROSTER_SIZE,
};
use crate::week::source::admits;
use crate::{round, Refused};

const BAD: &str = "DRAFT_BAD_REQUEST";
const VALUE_DECIMALS: usize = 1;
/// The pick cards a board carries.
pub const RECOMMENDATION_COUNT: usize = 5;
/// Starting seats assumed for a league whose lineup never synced: it only places the replacement
/// level.
const DEFAULT_STARTERS: usize = 10;
/// How far he must be expected to go from the pick in question before the answer stops being a
/// toss-up: at least this many picks, and before the season half a round.
const AVAILABILITY_MIN_THRESHOLD: i64 = 3;
/// In season he is only gone when he should go this share of my pick's number before it: a real room
/// follows ESPN's list to within a few names early on and scatters as it goes, so later any one
/// name is likelier to be left over. Measured on a ten-team ESPN draft of 2026-12-31, pick by pick.
const AVAILABILITY_GONE_SHARE: i64 = 4;
/// How old the engine's state may be and still price a board (`live_projection.FRESH_DAYS`).
pub const FRESH_DAYS: i64 = 2;
/// What built the values of a sport whose own model says everybody's season.
pub const MODEL_SEASONS: &str = "season-lines-1";
/// The most seats a lineup may carry and the most teams a room may seat.
const MAX_SEATS: i64 = 64;
pub(crate) const MAX_TEAMS: i64 = 64;
/// The most players a room's picks may name.
pub(crate) const MAX_PICKS: usize = 4_000;

/// The share of his value in this room a flagged player is discounted by when nothing projects his
/// games (a projection that does has already priced the ones he will miss).
fn injury_penalty(status: &str) -> f64 {
    match status.to_uppercase().as_str() {
        "OUT" | "INJURY_RESERVE" => 0.15,
        "SUSPENSION" | "DOUBTFUL" => 0.10,
        "QUESTIONABLE" | "DAY_TO_DAY" => 0.05,
        _ => 0.0,
    }
}

// ---- the request -------------------------------------------------------------------------------

fn yes() -> bool {
    true
}

fn cv() -> String {
    "cv".to_string()
}

/// One of the league's categories, with the label the room shows.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct CategoryIn {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default = "yes")]
    pub higher_is_better: bool,
    #[serde(default)]
    pub numerator: Option<String>,
    #[serde(default)]
    pub denominator: Option<String>,
    /// What a rate is counted per: 27 for an ERA. Basketball's are all 1.
    #[serde(default = "one")]
    pub per: f64,
    /// A second rate that is added to it: slugging, where the category is OPS. Basketball has none.
    #[serde(default)]
    pub plus: Option<Ratio>,
}

/// The league the room drafts for.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct LeagueIn {
    /// points | categories | roto
    pub format: String,
    /// A points league's own weights, in its order.
    #[serde(default)]
    pub weights: Weights,
    /// What it pays a position in place of those, by the position's name. Basketball pays every position alike.
    #[serde(default)]
    pub position_weights: PositionWeights,
    /// ESPN's default points weights: every row's points per game, and the volume a category board
    /// seeds its cohort on.
    pub default_weights: Weights,
    #[serde(default)]
    pub categories: Vec<CategoryIn>,
    /// Teams in the draft (the room's pick order, else the league's); None when neither says.
    #[serde(default)]
    pub league_size: Option<i64>,
    /// Draftable roster spots (the room's rounds, else the lineup's); None when neither says.
    #[serde(default)]
    pub rounds: Option<i64>,
    /// The lineup the room drafts for, in the league's order; empty for a league whose settings
    /// never synced.
    #[serde(default)]
    pub roster_slots: Vec<(String, i64)>,
    /// Hard caps by primary position.
    #[serde(default)]
    pub position_limits: BTreeMap<String, i64>,
    #[serde(default)]
    pub provider: Option<String>,
    /// The league's matchup periods as synced: where its playoffs fall is read off them.
    #[serde(default)]
    pub matchup_periods: Option<Value>,
    /// How many regular-season games one playoff-week game counts as; snapped to the steps offered.
    #[serde(default)]
    pub playoff_weight: Option<f64>,
}

/// One player of the pool before this season's games: a projection, else his last season.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct PriorIn {
    pub player_id: i64,
    /// Per game, by canonical key.
    pub line: BTreeMap<String, f64>,
    /// projection | baseline
    pub source: String,
    /// A projection's games; None where nothing projects them.
    #[serde(default)]
    pub projected_gp: Option<i64>,
    /// A baseline row's stored points per game; None is worked out from the line.
    #[serde(default)]
    pub fpts_avg: Option<f64>,
    #[serde(default)]
    pub dd_rate: Option<f64>,
    #[serde(default)]
    pub td_rate: Option<f64>,
    /// The team of his last qualifying season.
    #[serde(default)]
    pub team: Option<String>,
}

/// One player's season so far, per game.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct SeasonRowIn {
    pub player_id: i64,
    pub gp: i64,
    pub line: BTreeMap<String, f64>,
    /// Fantasy points per game under the house weights, as stored.
    #[serde(default)]
    pub fpts_avg: f64,
    #[serde(default)]
    pub team: Option<String>,
}

/// What is on file about one player beside his line.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema)]
pub struct PersonIn {
    pub player_id: i64,
    /// Where he plays now (`nba.player_profiles`).
    #[serde(default)]
    pub current_team: Option<String>,
    /// His coarse position in basketball (G, F-C): what a cap falls back to.
    #[serde(default)]
    pub coarse: Option<String>,
    /// ESPN's market snapshot carries him.
    #[serde(default)]
    pub in_market: bool,
    /// ESPN's rank on this league's board: this morning's in season, the snapshot's before. For a
    /// recap, that of the day the room was drafted.
    #[serde(default)]
    pub rank: Option<i64>,
    /// The snapshot's rank. Nothing reads it any more: `rank` is the snapshot's before the season.
    #[serde(default)]
    #[schemars(extend("deprecated" = true))]
    pub snapshot_rank: Option<i64>,
    /// The preseason crowd's average draft position. In season it decides nothing.
    #[serde(default)]
    pub adp: Option<f64>,
    /// ESPN's auction value on the same list as `rank`: what the recap prices a pick on.
    #[serde(default)]
    pub auction: Option<f64>,
    /// His ESPN primary position (PG ... C, or his sport's own).
    #[serde(default)]
    pub primary: Option<String>,
    /// The lineup slots he can start in, by ESPN's names.
    #[serde(default)]
    pub slots: Option<Vec<String>>,
    /// The market snapshot's injury flag; None is healthy.
    #[serde(default)]
    pub injury: Option<String>,
}

/// The room: who is drafted, by which seat, and whose pick is next.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema)]
pub struct RoomIn {
    #[serde(default)]
    pub my_slot: Option<i64>,
    #[serde(default)]
    pub punts: Vec<String>,
    /// cv | espn: what orders the pick cards.
    #[serde(default = "cv")]
    pub rank_source: String,
    /// ESPN ranks somebody: without it the cards are ordered by the room score whatever was asked.
    #[serde(default)]
    pub has_market: bool,
    /// One past the last pick made on the clock.
    #[serde(default)]
    pub front: Option<i64>,
    /// My next turn, counted from the front.
    #[serde(default)]
    pub my_next_pick: Option<i64>,
    /// Drafted by anyone.
    #[serde(default)]
    pub picked: Vec<i64>,
    /// Drafted by me.
    #[serde(default)]
    pub mine: Vec<i64>,
    /// My picks of players the database doesn't know yet, by pick number: they fill a slot too.
    #[serde(default)]
    pub unlisted: Vec<i64>,
    /// Seat -> the players it has drafted, every seat.
    #[serde(default)]
    pub seats: BTreeMap<i64, Vec<i64>>,
}

/// `POST /v1/draft/board`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct DraftRequest {
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    pub season: String,
    /// The day an in-season board counts from (the backend's rule: after opening night, and not an
    /// imported room or one that started before it); None values the preseason.
    #[serde(default)]
    pub first_day: Option<NaiveDate>,
    /// The whole season, every week, in order.
    #[serde(default)]
    pub calendar: Vec<CalendarWeek>,
    pub league: LeagueIn,
    /// The pool before this season's games, in the backend's order. Basketball's only, like `season_rows`: any
    /// other sport's players are priced here, and sending some is refused.
    #[serde(default)]
    pub players: Vec<PriorIn>,
    #[serde(default)]
    pub season_rows: Vec<SeasonRowIn>,
    #[serde(default)]
    pub people: Vec<PersonIn>,
    /// Today's injury report, in season: every player not cleared to play. None before it.
    #[serde(default)]
    pub live_injury: Option<BTreeMap<i64, String>>,
    #[serde(default)]
    pub room: RoomIn,
}

/// One player's row of the live projection.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct LiveRow {
    pub player_id: i64,
    /// The team the projection placed him on.
    #[serde(default)]
    pub team: Option<String>,
    /// His line in a game he plays.
    pub line: BTreeMap<String, f64>,
    /// `[first day, last day, games, chance, minutes, usage]` per run of his team's games.
    #[serde(default)]
    pub timeline: Value,
    /// What each part of the projection read about him: passed through for the reason beside his
    /// rank.
    #[serde(default)]
    pub parts: Value,
}

/// The live projection a board is priced on: the engine's state, or another sport's.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Live {
    pub as_of: NaiveDate,
    /// The coefficients that built it.
    #[serde(default)]
    pub version: Option<String>,
    /// Basketball's players.
    pub rows: Vec<LiveRow>,
    /// Another sport's (`sport::Source::seasons`).
    #[serde(skip)]
    pub seasons: Vec<SeasonLine>,
}

/// The engine's rows as a board counting from `first_day` reads them, or None when the state can't
/// price it: another season's, newer than the board's day, or more than `FRESH_DAYS` older. The
/// board then stands on the blend, as it does on a morning with no snapshot.
pub fn live_from(state: &engine::contract::State, season: &str, first_day: NaiveDate) -> Option<Live> {
    let age = (first_day - state.as_of).num_days();
    if state.season != season || !(0..=FRESH_DAYS).contains(&age) || state.rows.is_empty() {
        return None;
    }
    let rows: Vec<LiveRow> = state
        .sorted_rows()
        .into_iter()
        .map(|row| {
            let stats = row.line.stats;
            let line = BTreeMap::from([
                ("pts".to_string(), stats.pts),
                ("reb".to_string(), stats.reb),
                ("ast".to_string(), stats.ast),
                ("stl".to_string(), stats.stl),
                ("blk".to_string(), stats.blk),
                ("tov".to_string(), stats.tov),
                ("fgm".to_string(), stats.fgm),
                ("fga".to_string(), stats.fga),
                ("fg3m".to_string(), stats.fg3m),
                ("fg3a".to_string(), stats.fg3a),
                ("ftm".to_string(), stats.ftm),
                ("fta".to_string(), stats.fta),
                ("min".to_string(), row.line.min),
            ]);
            LiveRow {
                player_id: row.player,
                team: row.raw.team.clone(),
                line,
                timeline: serde_json::to_value(&row.raw.timeline).unwrap_or(Value::Null),
                parts: serde_json::to_value(&row.raw.parts).unwrap_or(Value::Null),
            }
        })
        .collect();
    let version = state.rows.values().map(|r| r.raw.version.as_str()).find(|v| !v.is_empty()).map(str::to_string);
    Some(Live { as_of: state.as_of, version, rows, seasons: Vec::new() })
}

// ---- the answer --------------------------------------------------------------------------------

/// His team's games inside the league's playoff weeks.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PlayoffGames {
    pub games: i64,
    /// On light nights.
    pub light: i64,
    pub per_week: Vec<i64>,
}

/// One valued player, in big-board order.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "DraftPlayer")]
pub struct PlayerOut {
    pub player_id: i64,
    /// His place over the full pool, drafted players included.
    pub cv_rank: usize,
    /// Not drafted by anyone.
    pub available: bool,
    /// Points per game under the league's weights, or the category index.
    pub value: f64,
    pub season_value: f64,
    /// His season's value over that of the last starter the league has at his position, before anybody is drafted:
    /// what the board is ordered by where no slot takes everybody. Left out in basketball, where it goes by
    /// `season_value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub over: Option<f64>,
    /// projection | baseline | season | live
    pub value_source: String,
    pub team: Option<String>,
    /// Effective games behind the value.
    pub season_games: f64,
    pub fpts_avg: f64,
    /// Games played this season and points per game in them; None before opening night.
    pub season_gp: Option<i64>,
    pub season_fpts_avg: Option<f64>,
    pub playoff: Option<PlayoffGames>,
    pub market_delta: Option<i64>,
    pub fit_value: Option<f64>,
    pub fit_rank: Option<usize>,
    pub availability: Option<&'static str>,
    pub cap_blocked: bool,
    pub room_rank: Option<usize>,
    pub room_score: Option<f64>,
    pub injury_status: Option<String>,
    /// Per game in basketball, and over his season in baseball.
    pub categories: Option<BTreeMap<String, Option<f64>>>,
    pub category_z: Option<Scores>,
    pub score: Option<f64>,
    /// What the live projection read about him, where it priced him.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_parts: Option<Value>,
}

/// A player ESPN ranks that no stat line can value.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MarketOnlyOut {
    pub player_id: i64,
    pub team: Option<String>,
    pub playoff: Option<PlayoffGames>,
    pub availability: Option<&'static str>,
    pub cap_blocked: bool,
    pub injury_status: Option<String>,
}

/// One term of a pick card.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PickCardComponent")]
pub struct Component {
    pub key: &'static str,
    pub label: &'static str,
    pub value: f64,
    pub in_score: bool,
    pub detail: String,
}

/// One pick card: a candidate with the whole score taken apart.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PickCard")]
pub struct Card {
    pub player_id: i64,
    pub primary_position: Option<String>,
    pub value: f64,
    pub season_value: f64,
    pub vorp: f64,
    pub score: f64,
    /// What ordered the cards: cv | espn.
    pub source: String,
    pub market_rank: Option<i64>,
    pub cv_rank: usize,
    pub components: Vec<Component>,
    /// One sentence on what drove the pick; the backend puts his name in front.
    pub reason: String,
}

/// Where the roster stands in each category, against an average team's pace.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct FitOut {
    pub needs: Vec<Need>,
    pub punts: Vec<String>,
    pub pace_source: &'static str,
    pub seats_drafted: usize,
}

/// The roster's players on one NBA team, who play the same nights.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StackOut {
    pub team: String,
    pub count: usize,
    pub player_ids: Vec<i64>,
}

/// The roster's own lineup pressure.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct CongestionOut {
    pub benched_per_week: f64,
    pub benched_season: f64,
    pub sample_weeks: Vec<i64>,
    pub season_weeks: i64,
    pub slots: usize,
    pub stacks: Vec<StackOut>,
    pub no_team: Vec<i64>,
    /// How many candidates the room scored.
    pub evaluated: usize,
}

/// The league's playoff weeks and the games in them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PlayoffsOut {
    pub weeks: Vec<i64>,
    pub rounds: Vec<Vec<i64>>,
    pub label: String,
    pub source: &'static str,
    pub weight: f64,
    pub weights: Vec<f64>,
    pub games_min: i64,
    pub games_max: i64,
    pub games_mean: f64,
}

/// What a board held in season valued differently.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct InSeasonOut {
    pub games_from: NaiveDate,
    /// What built the values: the live projection's name, or the blend's.
    pub model: &'static str,
    pub live_as_of: Option<NaiveDate>,
    pub live_version: Option<String>,
    /// Players the live projection values.
    pub live: usize,
    pub prior_games: i64,
    pub blended: usize,
    pub season_only: usize,
    /// Flagged today and not priced for it: hurt since the projection was made.
    pub injured_since_projection: usize,
}

/// Where the pool's lines came from, in players.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "DraftCounts")]
pub struct Counts {
    pub pool: usize,
    pub projection: usize,
    pub baseline: usize,
}

/// The room's board: every player valued, the pick cards, and what they were scored on.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct DraftAnswer {
    /// Every valued player, best first (the order `cv_rank` counts).
    pub players: Vec<PlayerOut>,
    /// In the order sent.
    pub market_only: Vec<MarketOnlyOut>,
    pub recommendations: Vec<Card>,
    /// What ordered the cards (the room's ask, or cv with no market to order by).
    pub rank_source: String,
    /// None in a points league.
    pub fit: Option<FitOut>,
    /// My players in the league's lineup.
    pub lineup: Lineup,
    pub congestion: CongestionOut,
    pub playoffs: Option<PlayoffsOut>,
    pub playoff_weight: f64,
    pub in_season: Option<InSeasonOut>,
    pub counts: Counts,
}

// ---- the pool ----------------------------------------------------------------------------------

/// The pool valued, and what the rest of the board reads about how it was built.
pub(crate) struct Pool {
    /// In the order the valuation was handed them.
    pub(crate) rows: BTreeMap<i64, Row>,
    /// Best first: the order `cv_rank` counts.
    pub(crate) entries: Vec<Valued>,
    /// The calendar the board counts on: what is left of it in season.
    weeks: Vec<Week>,
    /// None for roto, which has no playoffs, and with no calendar.
    schedule: Option<Schedule>,
    playoff_weight: f64,
    projected_gp: BTreeMap<i64, Option<i64>>,
    /// The players the live projection priced.
    live: BTreeSet<i64>,
    pub(crate) live_meta: Option<(NaiveDate, Option<String>)>,
    season_gp: BTreeMap<i64, i64>,
    season_fpts: BTreeMap<i64, f64>,
    blended: usize,
    season_only: usize,
    /// The slots each scores in as the kind of player he is, and the position he is listed at. Empty in basketball,
    /// whose players are one kind, and of whom the request says both.
    slots: BTreeMap<i64, Vec<String>>,
    listed: BTreeMap<i64, String>,
    /// What each is worth over the last starter at his position, where the board goes by it.
    over: BTreeMap<i64, f64>,
}

impl Pool {
    /// What a player is worth to somebody who drafts him, which is what a pick is judged by: his value, or how far it
    /// is over his position's last starter.
    pub(crate) fn worth(&self, v: &Valued) -> f64 {
        self.over.get(&v.id).copied().unwrap_or(v.value)
    }
}

/// A question that can't be priced, which is no fault of the one who asks.
pub const NO_PRICES: &str = "DRAFT_NO_PRICES";

pub(crate) fn bad(message: impl Into<String>) -> Refused {
    Refused::new(BAD, message)
}

pub(crate) fn format_of(league: &LeagueIn) -> Result<Format, Refused> {
    match league.format.as_str() {
        "points" => Ok(Format::Points),
        "categories" => Ok(Format::Categories),
        "roto" => Ok(Format::Roto),
        other => Err(bad(format!("no board for the format {other:?}"))),
    }
}

pub(crate) fn check(req: &DraftRequest, live: Option<&Live>) -> Result<(), Refused> {
    let league = &req.league;
    if !req.sport.is_default() {
        if !(req.players.is_empty() && req.season_rows.is_empty()) {
            return Err(bad(format!("the players of {} are priced here: send none", req.sport.key())));
        }
        if live.is_none_or(|l| l.seasons.is_empty()) {
            return Err(Refused::new(
                NO_PRICES,
                format!("nobody's {} season is projected in {} to draft by", req.season, req.sport.key()),
            ));
        }
    }
    check_positions(req.sport, &league.position_weights, BAD)?;
    if league.position_weights.values().flat_map(BTreeMap::values).any(|w| !w.is_finite()) {
        return Err(bad("a position's weight is not a number"));
    }
    if league.categories.len() > MAX_CATEGORIES {
        return Err(bad(format!("{} categories is more than a board values", league.categories.len())));
    }
    if league.weights.len() > MAX_WEIGHTS || league.default_weights.len() > MAX_WEIGHTS {
        return Err(bad("more points weights than a board reads"));
    }
    if league.weights.iter().chain(&league.default_weights).any(|(_, w)| !w.is_finite()) {
        return Err(bad("a points weight is not a number"));
    }
    let rows = req.players.len() + req.season_rows.len() + live.map_or(0, |l| l.rows.len() + l.seasons.len());
    if rows > MAX_BOARD_PLAYERS * 3 || req.people.len() > MAX_BOARD_PLAYERS * 3 {
        return Err(bad(format!("{rows} rows is more than a board reads")));
    }
    if league.league_size.is_some_and(|n| !(0..=MAX_TEAMS).contains(&n)) {
        return Err(bad("a league of that many teams is more than a room seats"));
    }
    if league.rounds.is_some_and(|n| !(0..=MAX_SEATS).contains(&n)) {
        return Err(bad("more rounds than a roster has spots"));
    }
    check_slots(&league.roster_slots)?;
    if league.playoff_weight.is_some_and(|w| !w.is_finite()) {
        return Err(bad("the playoff weight is not a number"));
    }
    let room = &req.room;
    let picks = room.picked.len() + room.mine.len() + room.seats.values().map(Vec::len).sum::<usize>();
    if picks > MAX_PICKS || room.seats.len() > MAX_TEAMS as usize || room.punts.len() > MAX_CATEGORIES {
        return Err(bad("more picks than a draft makes"));
    }
    if !matches!(room.rank_source.as_str(), "cv" | "espn") {
        return Err(bad(format!("no pick order called {:?}", room.rank_source)));
    }
    if req.people.iter().any(|p| p.adp.is_some_and(|a| !a.is_finite())) {
        return Err(bad("an ADP is not a number"));
    }
    if req.people.iter().any(|p| p.auction.is_some_and(|a| !a.is_finite())) {
        return Err(bad("an auction value is not a number"));
    }
    Ok(())
}

/// Refuse a lineup of more slots than a roster has spots.
pub(crate) fn check_slots(roster_slots: &[(String, i64)]) -> Result<(), Refused> {
    let counts = || roster_slots.iter().map(|(_, n)| *n);
    if roster_slots.len() > MAX_SEATS as usize
        || counts().any(|n| !(0..=MAX_SEATS).contains(&n))
        || counts().sum::<i64>() > MAX_SEATS
    {
        return Err(bad("more lineup slots than a roster has spots"));
    }
    Ok(())
}

fn number(id: i64, what: &str, value: Option<f64>) -> Result<(), Refused> {
    match value {
        Some(v) if !v.is_finite() => Err(bad(format!("player {id}'s {what} is not a number"))),
        _ => Ok(()),
    }
}

/// The league's lineup, its bench included: its own by our names for its slots, or its sport's usual one when it never
/// synced.
pub(crate) fn lineup_of(sport: Sport, own: &[(String, i64)]) -> Vec<(String, i64)> {
    if !own.is_empty() {
        return by_our_names(sport, own);
    }
    sport.usual_lineup().into_iter().map(|(id, count)| (sport.slots().name(id), count)).collect()
}

/// A lineup's slots by our names for them, where a provider has its own. Basketball's stand as they were sent.
fn by_our_names(sport: Sport, own: &[(String, i64)]) -> Vec<(String, i64)> {
    if sport.is_default() {
        return own.to_vec();
    }
    own.iter().map(|(slot, n)| (draft_lineup::canonical(sport, slot), *n)).collect()
}

/// How many of a roster's spots go to each kind of player: as many as start, and the bench in the same share. They add
/// up to the roster: what rounding down leaves goes to those it took the most from.
fn spots(sport: Sport, lineup: &[(String, i64)], rounds: Option<i64>) -> Vec<i64> {
    let slots = sport.slots();
    let mut starting = vec![0; slots.kinds()];
    for id in active_slots(lineup).iter().filter_map(|name| slots.starting(name)) {
        starting[slots.player_kind(id)] += 1;
    }
    let all: i64 = starting.iter().sum();
    let bench: i64 = lineup.iter().filter(|(name, _)| name == "BE").map(|(_, n)| (*n).max(0)).sum();
    let rounds = rounds.filter(|n| *n != 0).unwrap_or(all + bench);
    let all = all.max(1);
    let mut spots: Vec<i64> = starting.iter().map(|n| rounds * n / all).collect();
    let mut short: Vec<usize> = (0..spots.len()).filter(|kind| rounds * starting[*kind] % all > 0).collect();
    short.sort_by_key(|kind| (-(rounds * starting[*kind] % all), *kind));
    let left = rounds - spots.iter().sum::<i64>();
    short.into_iter().take(left.max(0) as usize).for_each(|kind| spots[kind] += 1);
    spots
}

/// The slots a player scores in as a kind of player: the ones he has, or those his position fills.
fn scores_at(sport: Sport, kind: usize, person: Option<&PersonIn>, position: &str, lineup: &[String]) -> Vec<String> {
    let slots = sport.slots();
    let his = |name: &str| slots.starting(name).is_some_and(|id| slots.player_kind(id) == kind);
    match person.and_then(|p| p.slots.as_ref()).filter(|s| !s.is_empty()) {
        Some(own) => own.iter().filter(|name| his(name)).cloned().collect(),
        None => {
            let names: BTreeSet<&String> = lineup.iter().filter(|name| admits(sport, name, position)).collect();
            names.into_iter().filter(|name| his(name)).cloned().collect()
        }
    }
}

/// The level of every slot of the league, out of everybody's value, best first (`scarcity`).
fn levels_of<'a>(starting: &[String], teams: i64, players: impl Iterator<Item = (f64, &'a [String], bool)>) -> Levels {
    let seats = scarcity::seats(starting, teams);
    let names: Vec<String> = seats.iter().map(|(name, _)| name.clone()).collect();
    let one = |(value, his, open): (f64, &[String], bool)| One {
        value,
        slots: scarcity::bits(&names, |slot| his.iter().any(|s| s == slot)),
        open,
    };
    let mut players: Vec<One> = players.map(one).collect();
    players.sort_by(|a, b| descending(a.value, b.value));
    Levels::of(&seats, &players)
}

/// The level a player of a sport's slots is measured against, and the slot it is of when that is a scarce one. Nobody
/// can start one who fills none of them, so he is worth no more than anybody left over.
fn level_of<'a>(levels: &'a Levels, sport: Sport, his: &[String], value: f64) -> (f64, Option<&'a str>) {
    let slots = sport.slots();
    let kind = |name: &str| slots.starting(name).map(|id| slots.player_kind(id));
    let fills = scarcity::bits(&levels.slots, |slot| his.iter().any(|s| s == slot));
    let whose = his.iter().find_map(|slot| kind(slot));
    levels.of_his(fills, |slot| kind(slot) == whose).unwrap_or((value.max(levels.highest()), None))
}

/// The pool as the Draft lab builds it for this league, valued.
pub(crate) fn build_pool(
    req: &DraftRequest,
    live: Option<&Live>,
    people: &BTreeMap<i64, &PersonIn>,
) -> Result<Pool, Refused> {
    let league = &req.league;
    let format = format_of(league)?;
    let by_category = format != Format::Points;
    check_weights(req.sport, &league.weights).map_err(|e| bad(e.message))?;
    check_weights(req.sport, &league.default_weights).map_err(|e| bad(e.message))?;
    let categories: Vec<Category> = league
        .categories
        .iter()
        .map(|c| Category {
            key: c.key.clone(),
            higher_is_better: c.higher_is_better,
            numerator: c.numerator.clone(),
            denominator: c.denominator.clone(),
            per: c.per,
            plus: c.plus.clone(),
        })
        .collect();
    check_categories(req.sport, &categories).map_err(|e| bad(e.message))?;
    if req.sport.is_default() && categories.iter().any(|c| c.plus.is_some() || !is_one(&c.per)) {
        return Err(bad("a basketball rate is makes over attempts"));
    }
    // one column per key: a key sent twice would be summed twice and kept once
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(twice) = categories.iter().find(|c| !keys.insert(c.key.as_str())) {
        return Err(bad(format!("the category {:?} is sent twice", twice.key)));
    }
    if by_category && categories.is_empty() {
        return Err(bad("a category board needs its categories"));
    }
    let calendar = calendar_of(&req.calendar, req.sport).map_err(|e| bad(e.message))?;
    let house = &league.default_weights;
    let current_team = |id: i64| people.get(&id).and_then(|p| named(&p.current_team));

    // the pool before this season's games: one row per player, the last one sent for a player sent twice
    let mut order: Vec<i64> = Vec::new();
    let mut pool: BTreeMap<i64, Row> = BTreeMap::new();
    let mut projected_gp: BTreeMap<i64, Option<i64>> = BTreeMap::new();
    let mut rates: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    for p in &req.players {
        check_line(p.player_id, &p.line).map_err(|e| bad(e.message))?;
        number(p.player_id, "points per game", p.fpts_avg)?;
        number(p.player_id, "double-double rate", p.dd_rate)?;
        number(p.player_id, "triple-double rate", p.td_rate)?;
        let source = match p.source.as_str() {
            "projection" => "projection",
            "baseline" => "baseline",
            other => return Err(bad(format!("player {} is valued off {other:?}", p.player_id))),
        };
        let line = StatLine::from_map(&p.line);
        if !pool.contains_key(&p.player_id) {
            order.push(p.player_id);
        }
        let fpts_avg = p.fpts_avg.unwrap_or_else(|| round(points_of(&line, house), 1));
        pool.insert(p.player_id, Row { id: p.player_id, line, fpts_avg, team: named(&p.team), source });
        projected_gp.insert(p.player_id, p.projected_gp);
        if p.dd_rate.is_some() || p.td_rate.is_some() {
            rates.insert(p.player_id, (p.dd_rate.unwrap_or(0.0), p.td_rate.unwrap_or(0.0)));
        } else {
            rates.remove(&p.player_id);
        }
    }

    let mut season_gp = BTreeMap::new();
    let mut season_fpts = BTreeMap::new();
    let (mut blended, mut season_only) = (0, 0);
    let mut week_games: BTreeMap<i64, BTreeMap<i64, f64>> = BTreeMap::new();
    let mut games_left: BTreeMap<i64, f64> = BTreeMap::new();
    let mut live_meta = None;

    if let Some(first_day) = req.first_day {
        // this season's games folded into every line
        for s in &req.season_rows {
            check_line(s.player_id, &s.line).map_err(|e| bad(e.message))?;
            number(s.player_id, "points per game", Some(s.fpts_avg))?;
            if s.gp < 1 {
                continue;
            }
            season_gp.insert(s.player_id, s.gp);
            season_fpts.insert(s.player_id, round(s.fpts_avg, 1));
            let season = Row {
                id: s.player_id,
                line: StatLine::from_map(&s.line),
                fpts_avg: s.fpts_avg,
                team: named(&s.team),
                source: "season",
            };
            match pool.get(&s.player_id) {
                Some(prior) => {
                    let folded = blend(prior, &season, s.gp);
                    pool.insert(s.player_id, folded);
                    blended += 1;
                }
                None if s.gp >= SEASON_ONLY_MIN_GP => {
                    order.push(s.player_id);
                    pool.insert(s.player_id, season);
                    season_only += 1;
                }
                None => {}
            }
        }

        // then the live projection over it: its line and its games, for every player it carries
        if let Some(live) = live.filter(|_| !calendar.is_empty()) {
            let days = team_days(&calendar, first_day);
            let mut last: BTreeMap<i64, &LiveRow> = BTreeMap::new();
            let mut live_order: Vec<i64> = Vec::new();
            for r in &live.rows {
                check_line(r.player_id, &r.line).map_err(|e| bad(e.message))?;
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
                        let games = pyfloat::sum(by_week.values().copied());
                        (by_week, games)
                    }
                    None => (BTreeMap::new(), games_from(&timeline, first_day)),
                };
                let line = row_line(&r.line);
                let fpts_avg = round(points_of(&line, house), 1);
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
            if !week_games.is_empty() {
                live_meta = Some((live.as_of, live.version.clone()));
            }
        }
    }
    let seasons: &[SeasonLine] = live.filter(|_| !req.sport.is_default()).map_or(&[], |l| &l.seasons);
    let live_ids: BTreeSet<i64> = week_games.keys().copied().chain(seasons.iter().map(|s| s.player_id)).collect();
    if let Some(live) = live.filter(|_| !seasons.is_empty()) {
        live_meta = Some((live.as_of, live.version.clone()));
    }
    if order.len() > MAX_BOARD_PLAYERS || seasons.len() > MAX_BOARD_PLAYERS {
        return Err(bad(format!("{} players is more than a board reads", order.len())));
    }

    // the calendar the board counts on: what is left of it in season
    let weeks = match req.first_day {
        Some(day) => trimmed(&calendar, day),
        None => calendar.clone(),
    };
    if req.first_day.is_some() {
        let full = team_games(&calendar);
        let left = team_games(&weeks);
        for id in &order {
            if games_left.contains_key(id) {
                continue;
            }
            let team = current_team(*id).or_else(|| pool[id].team.clone());
            let projected = projected_gp.get(id).copied().flatten();
            games_left.insert(*id, share_left(projected, team.as_ref(), &full, &left));
        }
    }

    // where the league's playoffs fall on it: none for roto, which scores the whole calendar once
    let roto = format == Format::Roto;
    let window = playoff_window(league.matchup_periods.as_ref(), league.provider.as_deref(), weeks.len() as i64);
    let playoff_weeks: Vec<i64> = if weeks.is_empty() || roto { Vec::new() } else { window.weeks.clone() };
    let schedule = (!weeks.is_empty() && !window.weeks.is_empty() && !roto).then(|| playoff_schedule(&window, &weeks));
    let (split, counted_weeks) = team_weeks(&weeks, &playoff_weeks);
    let playoff_weight = playoff_weight_of(league.playoff_weight);
    let lineup = lineup_of(req.sport, &league.roster_slots);
    let model = LeagueModel {
        sport: req.sport,
        format,
        categories: if by_category { categories } else { Vec::new() },
        // a category board reads weights only to seed its cohort, on ESPN's defaults
        point_weights: if by_category { house.clone() } else { league.weights.clone() },
        position_weights: if by_category { PositionWeights::new() } else { league.position_weights.clone() },
        league_size: league.league_size.filter(|n| *n != 0).unwrap_or(DEFAULT_LEAGUE_SIZE),
        roster_size: league.rounds.filter(|n| *n != 0).unwrap_or(DEFAULT_ROSTER_SIZE),
        spots: spots(req.sport, &lineup, league.rounds),
        counted_weeks,
        team_weeks: split,
        playoff_weight,
        // the live projection says which games he misses, so a replacement is charged for those
        fill_missed: !week_games.is_empty(),
    };

    let mut players: Vec<ProjectedPlayer> = order
        .iter()
        .map(|id| {
            let row = &pool[id];
            let by_week = week_games.get(id);
            let placed = by_week.is_some_and(|w| !w.is_empty());
            let games = match games_left.get(id) {
                Some(left) if req.first_day.is_some() => Some(*left),
                _ => projected_gp.get(id).copied().flatten().filter(|g| *g != 0).map(|g| g as f64),
            };
            // where the live projection placed his games, the team it placed him on: a trade since
            // doesn't read as games missed
            let team = if placed && row.team.is_some() {
                row.team.clone()
            } else {
                current_team(*id).or_else(|| row.team.clone())
            };
            let (dd, td) = rates.get(id).map_or((None, None), |(d, t)| (Some(*d), Some(*t)));
            ProjectedPlayer {
                id: *id,
                kind: 0,
                position: None,
                line: row.line.clone(),
                fpts_avg: row.fpts_avg,
                games,
                team,
                dd_rate: dd,
                td_rate: td,
                phase_games: by_week.and_then(|w| phase_games(w, &playoff_weeks)),
            }
        })
        .collect();
    let mut listed: BTreeMap<i64, String> = BTreeMap::new();
    for s in seasons {
        let id = s.player_id;
        let position = people.get(&id).and_then(|p| named(&p.primary)).unwrap_or_else(|| s.position.clone());
        let line = StatLine(s.line.clone());
        let team = current_team(id).or_else(|| s.team.clone());
        players.push(ProjectedPlayer {
            id,
            kind: s.kind,
            position: Some(position.clone()),
            fpts_avg: round(points_of(&line, house), 1),
            line,
            games: Some(s.games),
            team,
            dd_rate: None,
            td_rate: None,
            phase_games: None,
        });
        listed.insert(id, position);
    }
    let mut entries = value_pool(&players, &model);
    if let Some(v) = entries.iter().find(|v| !finite(v)) {
        return Err(bad(format!("player {}'s value is not a number (lines or weights too large)", v.id)));
    }

    // another sport's players, each as the kind he is worth the most as, in the order of what he is worth over the last
    // starter at his position
    let (mut slots, mut over) = (BTreeMap::new(), BTreeMap::new());
    if !seasons.is_empty() {
        let as_kind: BTreeMap<(i64, usize), &ProjectedPlayer> = players.iter().map(|p| ((p.id, p.kind), p)).collect();
        let starting = active_slots(&lineup);
        for v in &entries {
            let p = as_kind[&(v.id, v.kind)];
            let row =
                Row { id: v.id, line: p.line.clone(), fpts_avg: p.fpts_avg, team: p.team.clone(), source: "live" };
            pool.insert(v.id, row);
            let person = people.get(&v.id).copied();
            slots.insert(v.id, scores_at(req.sport, v.kind, person, &listed[&v.id], &starting));
        }
        if req.sport.anyones_slot().is_none() {
            let leveled = |entries: &[Valued], slots: &BTreeMap<i64, Vec<String>>| {
                let everybody = entries.iter().map(|v| (v.season_value, slots[&v.id].as_slice(), true));
                levels_of(&starting, model.league_size, everybody)
            };
            let mut levels = leveled(&entries, &slots);
            // one who is two kinds is the one that leaves him further over its last starter
            let mut turned = false;
            for v in entries.iter_mut().filter(|v| v.otherwise.is_some()) {
                let other = v.otherwise.take().expect("it was looked at above");
                let person = people.get(&v.id).copied();
                let its = scores_at(req.sport, other.kind, person, &listed[&v.id], &starting);
                let over =
                    |v: &Valued, his: &[String]| v.season_value - level_of(&levels, req.sport, his, v.season_value).0;
                if over(&other, &its) > over(v, &slots[&v.id]) {
                    let p = as_kind[&(v.id, other.kind)];
                    let row = pool.get_mut(&v.id).expect("he was put there above");
                    (row.line, row.fpts_avg) = (p.line.clone(), p.fpts_avg);
                    slots.insert(v.id, its);
                    *v = *other;
                    turned = true;
                }
            }
            if turned {
                levels = leveled(&entries, &slots);
            }
            for v in &entries {
                let (level, _) = level_of(&levels, req.sport, &slots[&v.id], v.season_value);
                over.insert(v.id, round(v.season_value - level, VALUE_DECIMALS));
            }
            entries.sort_by(|a, b| {
                let worth = |v: &Valued| (over[&v.id], v.season_value);
                let ((a_over, a_season), (b_over, b_season)) = (worth(a), worth(b));
                // a category's index is rounded, so many a pair is worth the same by it
                descending(a_over, b_over)
                    .then(descending(a_season, b_season))
                    .then(descending(a.z_sum.unwrap_or(0.0), b.z_sum.unwrap_or(0.0)))
                    .then(a.id.cmp(&b.id))
            });
        }
    }
    Ok(Pool {
        rows: pool,
        entries,
        weeks,
        schedule,
        playoff_weight,
        projected_gp,
        live: live_ids,
        live_meta,
        season_gp,
        season_fpts,
        blended,
        season_only,
        slots,
        listed,
        over,
    })
}

// ---- the room ----------------------------------------------------------------------------------

/// One valued player as the room scores him.
struct Candidate<'a> {
    id: i64,
    /// Which kind of player he is valued as (`Slots::player_kind`).
    kind: usize,
    value: f64,
    team: Option<String>,
    market_rank: Option<i64>,
    cv_rank: usize,
    season_value: f64,
    z: Option<&'a Scores>,
    /// His games are projected: his availability is already in his value.
    games_projected: bool,
    expected_games: f64,
    share: f64,
    fit_value: Option<f64>,
    position: Option<&'a str>,
    slots: Option<&'a [String]>,
    available: bool,
    blocked: bool,
    injury: Option<&'a str>,
    new_injury: bool,
    live: bool,
    /// His value in this room: the punted categories left out.
    room_per_game: f64,
    room_value: f64,
    /// What a game of his that sits on the bench loses.
    a_game: f64,
}

impl Candidate<'_> {
    /// Whether he can fill a seat only `position` fills: ESPN's lineup slots when known, his
    /// primary position otherwise.
    fn eligible_at(&self, position: &str) -> bool {
        match self.slots {
            Some(slots) => slots.iter().any(|s| s == position),
            None => self.position == Some(position),
        }
    }

    fn in_lineup(&self) -> congestion::Player {
        congestion::Player {
            id: self.id,
            value: pyfloat::max(self.a_game, 0.0),
            team: self.team.clone(),
            slots: self.slots.map(|s| s.iter().cloned().collect()),
            position: self.position.map(str::to_string),
            share: self.share,
        }
    }
}

/// One candidate's room score, term by term.
struct Terms<'a, 'c> {
    c: &'c Candidate<'a>,
    /// The replacement level he is measured against, balanced and in the room's values.
    bar: f64,
    room_bar: f64,
    /// The short position `bar` came from; None for the league's last starter.
    bar_position: Option<&'c str>,
    vorp: f64,
    punts: f64,
    injury: f64,
    /// Information only: what the roster's needs would add.
    category_fit: f64,
    congestion: f64,
    congestion_detail: String,
    score: f64,
}

fn descending(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

/// How many of the top `size` candidates by `key` are undrafted.
fn tier_left(candidates: &[&Candidate], size: i64, key: fn(&Candidate) -> f64) -> usize {
    if size <= 0 {
        return 0;
    }
    let mut top: Vec<&Candidate> = candidates.to_vec();
    top.sort_by(|a, b| descending(key(a), key(b)));
    top.iter().take(size as usize).filter(|c| c.available).count()
}

/// The replacement level a candidate is measured against, in `key` values: the league's last
/// starter still to be filled, and a lower level only at a position whose own seats the league
/// can't fill.
///
/// A basketball lineup is mostly seats anyone can fill, so the players a league starts are its best
/// `league size x starting seats` whatever they play, and the level is the last of them. A position
/// earns its own when the seats only it can fill outnumber the players worth starting in them. Both
/// are the marginal starter still to be filled: the tier is fixed against the full pool, drafted or
/// not, and the count of it still undrafted is indexed into the players available.
fn replacement_levels(
    candidates: &[Candidate],
    pool: &[&Candidate],
    seats: &[String],
    lineup_known: bool,
    league_size: i64,
    key: fn(&Candidate) -> f64,
) -> (f64, Vec<(&'static str, f64)>) {
    let starting = if lineup_known { seats.len() } else { DEFAULT_STARTERS } as i64;
    let need = league_size * starting;
    let mut available: Vec<f64> = pool.iter().map(|c| key(c)).collect();
    available.sort_by(|a, b| descending(*a, *b));
    if available.is_empty() || need <= 0 {
        return (0.0, Vec::new());
    }
    let all: Vec<&Candidate> = candidates.iter().collect();
    let left = tier_left(&all, need, key);
    let overall = available[left.min(available.len() - 1)];

    let mut short = Vec::new();
    for position in ESPN_POSITIONS {
        let dedicated = league_size * seats.iter().filter(|s| s.as_str() == position).count() as i64;
        if dedicated <= 0 {
            continue;
        }
        let eligible: Vec<&Candidate> = candidates.iter().filter(|c| c.eligible_at(position)).collect();
        let mut values: Vec<f64> = pool.iter().filter(|c| c.eligible_at(position)).map(|c| key(c)).collect();
        values.sort_by(|a, b| descending(*a, *b));
        if values.is_empty() {
            continue;
        }
        let still_to_fill = tier_left(&eligible, dedicated, key);
        if still_to_fill == 0 {
            continue;
        }
        let bar = values[still_to_fill.min(values.len() - 1)];
        if bar < overall {
            short.push((position, bar));
        }
    }
    (overall, short)
}

/// A candidate's replacement level, and the short position it came from, if any.
fn bar_for(c: &Candidate, overall: f64, short: &[(&'static str, f64)]) -> (f64, Option<&'static str>) {
    let (mut bar, mut position) = (overall, None);
    for (at, level) in short {
        if *level < bar && c.eligible_at(at) {
            (bar, position) = (*level, Some(*at));
        }
    }
    (bar, position)
}

/// What the candidates are measured against.
enum Bars {
    /// The league's last starter, and lower ones at the positions that are short of their own: basketball's.
    Line { overall: f64, short: Vec<(&'static str, f64)> },
    /// The last starter at each slot, in a sport with no slot that takes everybody.
    Slots { sport: Sport, levels: Levels },
}

impl Bars {
    fn of_his(&self, c: &Candidate, value: f64) -> (f64, Option<&str>) {
        match self {
            Bars::Line { overall, short } => bar_for(c, *overall, short),
            Bars::Slots { sport, levels } => level_of(levels, *sport, c.slots.unwrap_or_default(), value),
        }
    }
}

/// Python's `repr` of a number the board rounded: `12.0`, `-0.5`.
fn shown(x: f64) -> String {
    format!("{x:?}")
}

fn congestion_detail(pen: &congestion::Penalty) -> String {
    if let Some(reason) = pen.reason {
        return reason.to_string();
    }
    let team = pen.team.as_deref().unwrap_or("None");
    if pen.games == 0 {
        return format!("no games on the calendar for {team}");
    }
    let shared =
        if pen.stack > 0 { format!("; {} would share {team}'s schedule", pen.stack + 1) } else { String::new() };
    if pen.value < 0.0 {
        let weeks = format!("{} week{}", pen.weeks, if pen.weeks != 1 { "s" } else { "" });
        return format!("would bench ~{:.1}/week of starter value over {weeks}{shared}", pen.per_week);
    }
    format!("fits the lineup every game night{shared}")
}

fn replacement_detail(t: &Terms, league_size: i64) -> String {
    let bar = shown(round(t.bar, VALUE_DECIMALS));
    if let Some(position) = t.bar_position {
        return format!(
            "replacement at {position} is {bar} — below the league's last starter: startable {position} are short"
        );
    }
    if league_size == 0 {
        return "no league size on file — measured from zero".to_string();
    }
    format!("replacement is {bar}, the last starter in a {league_size}-team league")
}

fn injury_detail(c: &Candidate) -> String {
    let Some(injury) = c.injury else {
        return "no injury flag".to_string();
    };
    if c.new_injury {
        return format!("listed {injury} today, hurt since his projection was made");
    }
    if c.live {
        return format!(
            "listed {injury} — already in the {:.0} games the live projection expects him to play",
            c.expected_games
        );
    }
    if c.games_projected {
        return format!("listed {injury} — already in his {:.0} projected games", c.expected_games);
    }
    format!("listed {injury}")
}

fn punt_detail(fit: &FitModel, punts: &[String], t: &Terms) -> String {
    if punts.is_empty() {
        return "nothing punted — every category counts".to_string();
    }
    let named: Vec<&str> = punts
        .iter()
        .map(|key| match fit.needs.iter().find(|n| &n.key == key) {
            Some(need) => need.label.as_str(),
            None => key.as_str(),
        })
        .collect();
    let own = round(t.c.room_value - t.c.season_value, VALUE_DECIMALS);
    let bar = round(t.room_bar - t.bar, VALUE_DECIMALS);
    format!("without {}: his value {own:+.1}, replacement {bar:+.1}", named.join(", "))
}

/// Which categories this roster is short of that the candidate moves: the two largest need-weighted
/// movers, in season-value points. Information, not a term.
fn fit_detail(fit: &FitModel, z: Option<&Scores>) -> String {
    let drivers: Vec<(&Need, f64)> = fit.drivers(z).into_iter().filter(|(need, _)| !need.punted).take(2).collect();
    if drivers.is_empty() {
        return "balanced: no category need pulls this pick either way".to_string();
    }
    let parts: Vec<String> = drivers
        .iter()
        .map(|(need, shift)| {
            let amount = shift * CATEGORY_VALUE_SCALE * DEFAULT_GAMES;
            let side = if need.need > 0.0 { "behind" } else { "ahead of" };
            format!("{amount:+.1} {} ({:.1}σ {side} pace)", need.label, need.need.abs())
        })
        .collect();
    format!("{} — not in the score", parts.join(", "))
}

/// One sentence naming what drove the pick, less his name: under `espn` ESPN's rank, under `cv` the
/// terms and where ESPN has him.
fn reason(t: &Terms, rank_source: &str) -> String {
    let at = t.bar_position.map(|p| format!(" at {p}")).unwrap_or_default();
    let rank = t.c.market_rank;
    if rank_source == "espn" {
        let top = rank.map_or("unranked by ESPN".to_string(), |r| format!("ESPN's #{r}"));
        return format!("{top} and the best left on their board; CV has him {:+.1} over replacement{at}", t.vorp);
    }
    let mut parts = vec![format!("{:+.1} over replacement{at}", t.vorp)];
    if t.punts != 0.0 {
        parts.push(format!("{:+.1} for your punts", t.punts));
    }
    if t.injury != 0.0 {
        parts.push(format!("{:+.1} for {}", t.injury, t.c.injury.unwrap_or("None")));
    }
    if t.congestion != 0.0 {
        parts.push(format!("{:+.1} for lineup congestion", t.congestion));
    }
    let place = rank.map_or("unranked by ESPN".to_string(), |r| format!("ESPN has him #{r}"));
    format!("{}; {place}", parts.join(", "))
}

fn card(t: &Terms, fit: Option<&FitModel>, punts: &[String], rank_source: &str, league_size: i64) -> Card {
    let c = t.c;
    let mut components = vec![
        Component {
            key: "season_value",
            label: "Season value",
            value: c.season_value,
            in_score: false,
            detail: format!("{} per game over a projected season", shown(c.value)),
        },
        Component {
            key: "vorp",
            label: "Value over replacement",
            value: t.vorp,
            in_score: true,
            detail: replacement_detail(t, league_size),
        },
    ];
    if let Some(fit) = fit {
        components.push(Component {
            key: "punts",
            label: "Punted categories",
            value: t.punts,
            in_score: true,
            detail: punt_detail(fit, punts, t),
        });
    }
    components.push(Component {
        key: "injury",
        label: "Injury risk",
        value: t.injury,
        in_score: true,
        detail: injury_detail(c),
    });
    components.push(Component {
        key: "congestion",
        label: "Lineup congestion",
        value: t.congestion,
        in_score: true,
        detail: t.congestion_detail.clone(),
    });
    if let Some(fit) = fit {
        components.push(Component {
            key: "category_fit",
            label: "Category fit",
            value: t.category_fit,
            in_score: false,
            detail: fit_detail(fit, c.z),
        });
    }
    Card {
        player_id: c.id,
        primary_position: c.position.map(str::to_string),
        value: c.value,
        season_value: c.season_value,
        vorp: t.vorp,
        score: t.score,
        source: rank_source.to_string(),
        market_rank: c.market_rank,
        cv_rank: c.cv_rank,
        components,
        reason: reason(t, rank_source),
    }
}

// ---- positions and caps ------------------------------------------------------------------------

/// A player's primary coarse position: the first part of `F-C` is F.
fn coarse_group(position: Option<&str>) -> Option<&'static str> {
    let head = position?.split('-').next()?.trim().to_uppercase();
    ["G", "F", "C"].into_iter().find(|g| *g == head)
}

/// Whether drafting a player would break a hard cap.
///
/// ESPN counts caps by primary position. That is exact whenever the market knows every rostered
/// player's primary position; when it doesn't, the check falls back to coarse position groups, and
/// a group is enforceable only when every ESPN position in it is capped. A candidate whose own
/// position the league doesn't cap is answered outright.
pub(crate) struct Caps<'a> {
    limits: &'a BTreeMap<String, i64>,
    roster_known: bool,
    exact: BTreeMap<&'a str, i64>,
    coarse_caps: BTreeMap<&'static str, i64>,
    coarse: BTreeMap<&'static str, i64>,
}

impl<'a> Caps<'a> {
    pub(crate) fn new(
        limits: &'a BTreeMap<String, i64>,
        mine: &BTreeSet<i64>,
        people: &BTreeMap<i64, &'a PersonIn>,
    ) -> Self {
        let primary = |id: &i64| people.get(id).and_then(|p| p.primary.as_deref()).filter(|p| !p.is_empty());
        let mut exact: BTreeMap<&str, i64> = BTreeMap::new();
        let mut coarse: BTreeMap<&'static str, i64> = BTreeMap::new();
        for id in mine {
            if let Some(position) = primary(id) {
                *exact.entry(position).or_insert(0) += 1;
            }
            if let Some(group) = coarse_group(people.get(id).and_then(|p| p.coarse.as_deref())) {
                *coarse.entry(group).or_insert(0) += 1;
            }
        }
        // caps summed into the groups coarse positions can enforce: every position of a group capped
        let mut groups: BTreeMap<&'static str, Vec<i64>> = BTreeMap::new();
        for (position, cap) in limits {
            let group = match position.to_uppercase().as_str() {
                "PG" | "SG" => "G",
                "SF" | "PF" => "F",
                "C" => "C",
                _ => continue,
            };
            groups.entry(group).or_default().push(*cap);
        }
        let coarse_caps = groups
            .into_iter()
            .filter(|(group, caps)| caps.len() == if *group == "C" { 1 } else { 2 })
            .map(|(group, caps)| (group, caps.iter().sum()))
            .collect();
        Caps { limits, roster_known: mine.iter().all(|id| primary(id).is_some()), exact, coarse_caps, coarse }
    }

    pub(crate) fn blocked(&self, person: Option<&PersonIn>) -> bool {
        if self.limits.is_empty() {
            return false;
        }
        if let Some(position) = person.and_then(|p| p.primary.as_deref()).filter(|p| !p.is_empty()) {
            match self.limits.get(position) {
                // no roster can breach a cap that doesn't exist
                None => return false,
                Some(cap) if self.roster_known => return self.exact.get(position).copied().unwrap_or(0) >= *cap,
                Some(_) => {}
            }
        }
        match coarse_group(person.and_then(|p| p.coarse.as_deref())) {
            Some(group) => match self.coarse_caps.get(group) {
                Some(cap) => self.coarse.get(group).copied().unwrap_or(0) >= *cap,
                None => false,
            },
            None => false,
        }
    }
}

/// Where the room is expected to take each player, and how many picks after mine he is likely to last
/// to it, or before mine gone by it: what availability goes by.
struct Expected {
    at: BTreeMap<i64, f64>,
    likely: f64,
    gone: f64,
}

impl Expected {
    /// Before the season the crowd's ADP says it, ESPN's rank for a player without one, and half a
    /// round either way is a toss-up.
    ///
    /// Once it runs ADP is the preseason's, and the room drafts off ESPN's list of the morning. So a
    /// player goes when everyone still there and ranked above him has: his place among those left,
    /// counted from the pick on the clock. One who fell past his rank is next up, not long gone.
    fn of(req: &DraftRequest, people: &BTreeMap<i64, &PersonIn>, removed: &BTreeSet<i64>) -> Option<Expected> {
        let horizon = req.room.my_next_pick?;
        let league_size = req.league.league_size.filter(|n| *n != 0)?;
        if req.first_day.is_none() {
            let at = people
                .values()
                .filter(|p| p.in_market)
                .filter_map(|p| Some((p.player_id, p.adp.or(p.rank.map(|r| r as f64))?)))
                .collect();
            let half_round = AVAILABILITY_MIN_THRESHOLD.max(pyfloat::round_int(league_size as f64 / 2.0)) as f64;
            return Some(Expected { at, likely: half_round, gone: half_round });
        }
        let front = req.room.front?;
        let mut left: Vec<(i64, i64)> = people
            .values()
            .filter(|p| !removed.contains(&p.player_id))
            .filter_map(|p| Some((p.rank?, p.player_id)))
            .collect();
        left.sort_unstable();
        let at = left.iter().zip(front..).map(|((_, id), pick)| (*id, pick as f64)).collect();
        let gone = AVAILABILITY_MIN_THRESHOLD.max(horizon / AVAILABILITY_GONE_SHARE) as f64;
        Some(Expected { at, likely: AVAILABILITY_MIN_THRESHOLD as f64, gone })
    }
}

/// Likely, toss-up or gone, from where the room is expected to take him against my next pick. While
/// I am on the clock everyone ESPN lists is likely.
fn availability(id: i64, expected: Option<&Expected>, horizon: Option<i64>, on_clock: bool) -> Option<&'static str> {
    let horizon = horizon?;
    let expected = expected?;
    let gap = expected.at.get(&id)? - horizon as f64;
    Some(if on_clock || gap >= expected.likely {
        "likely"
    } else if gap <= -expected.gone {
        "gone"
    } else {
        "tossup"
    })
}

// ---- the board ---------------------------------------------------------------------------------

/// The Draft lab's board for one room. `live` is the engine's rows when its state can price the
/// board (`live_from`); with none an in-season board stands on the blend.
pub fn board(req: &DraftRequest, live: Option<&Live>) -> Result<DraftAnswer, Refused> {
    check(req, live)?;
    let league = &req.league;
    // one entry per player, the last one sent for a player sent twice
    let people: BTreeMap<i64, &PersonIn> = req.people.iter().map(|p| (p.player_id, p)).collect();
    let pool = build_pool(req, live, &people)?;
    let by_category = format_of(league)? != Format::Points;
    let room = &req.room;

    let mine: BTreeSet<i64> = room.mine.iter().copied().collect();
    let removed: BTreeSet<i64> = room.picked.iter().copied().chain(mine.iter().copied()).collect();
    let person = |id: i64| people.get(&id).copied();
    let slots_of = |id: i64| {
        let his = pool.slots.get(&id).map(Vec::as_slice).or_else(|| person(id).and_then(|p| p.slots.as_deref()));
        his.filter(|s| !s.is_empty())
    };
    let primary_of = |id: i64| {
        let listed = person(id).and_then(|p| p.primary.as_deref()).filter(|p| !p.is_empty());
        listed.or_else(|| pool.listed.get(&id).map(String::as_str))
    };
    let market_injury = |id: i64| person(id).filter(|p| p.in_market).and_then(|p| p.injury.as_deref());
    // his injury flag: today's report in season, the market snapshot's before
    let injury_of = |id: i64| match &req.live_injury {
        Some(today) => today.get(&id).map(String::as_str),
        None => market_injury(id),
    };
    // hurt since the projection was made: flagged today, not priced by the live projection, and
    // healthy on the market snapshot
    let new_injury: BTreeSet<i64> = req
        .live_injury
        .iter()
        .flat_map(|today| today.keys())
        .filter(|id| !pool.live.contains(id) && market_injury(**id).is_none())
        .copied()
        .collect();
    let caps = Caps::new(&league.position_limits, &mine, &people);
    let shown_team = |id: i64, row_team: Option<&String>| {
        person(id).and_then(|p| named(&p.current_team)).or_else(|| row_team.cloned())
    };
    let playoff_of = |team: Option<&String>| {
        let on = pool.schedule.as_ref()?.teams.get(team?)?;
        Some(PlayoffGames { games: on.games, light: on.light, per_week: on.per_week.clone() })
    };
    let on_clock = matches!((room.my_next_pick, room.front), (Some(next), Some(front)) if next <= front);
    let expected = Expected::of(req, &people, &removed);
    let available_to_me = |id: i64| availability(id, expected.as_ref(), room.my_next_pick, on_clock);

    // what this roster is short of and what it has conceded: None in a points league, which has no
    // per-category scores to weigh
    let fit: Option<FitModel> = by_category.then(|| {
        let ranked: Vec<(i64, Option<&Scores>)> = pool.entries.iter().map(|v| (v.id, v.for_a_team())).collect();
        let categories: Vec<(String, String)> = league
            .categories
            .iter()
            .map(|c| (c.key.clone(), c.label.clone().unwrap_or_else(|| c.key.clone())))
            .collect();
        // none of the seats without a confirmed one of my own: my roster would be among the teams
        // I am measured against
        let opponents: Vec<Vec<i64>> = match room.my_slot {
            Some(my_slot) => room
                .seats
                .iter()
                .filter(|(seat, ids)| **seat != my_slot && !ids.is_empty())
                .map(|(_, ids)| ids.clone())
                .collect(),
            None => Vec::new(),
        };
        let tier = draftable_tier_size(league.league_size, league.rounds);
        build_fit_model(&ranked, &mine, &categories, tier, &room.punts, &opponents)
    });
    let fit_values: Vec<Option<f64>> = pool
        .entries
        .iter()
        .map(|v| fit.as_ref().map(|f| category_index(req.sport, f.fit_z(v.z_sum.unwrap_or(0.0), v.for_a_team()))))
        .collect();
    // by fit among the players still available, over his position's last starter where the board goes by
    // that, who is worth as much more or less to this roster; ties keep the balanced order
    let last_starters = (by_category && !pool.over.is_empty()).then(|| {
        let starting = active_slots(&lineup_of(req.sport, &league.roster_slots));
        let teams = league.league_size.filter(|n| *n != 0).unwrap_or(DEFAULT_LEAGUE_SIZE);
        let fits = pool.entries.iter().zip(&fit_values);
        levels_of(&starting, teams, fits.map(|(v, fit)| (fit.unwrap_or(0.0), pool.slots[&v.id].as_slice(), true)))
    });
    let level = |i: usize, fit: f64| match &last_starters {
        Some(levels) => level_of(levels, req.sport, &pool.slots[&pool.entries[i].id], fit).0,
        None => 0.0,
    };
    let mut by_fit: Vec<(usize, f64)> = fit_values
        .iter()
        .enumerate()
        .filter(|(i, _)| !removed.contains(&pool.entries[*i].id))
        .filter_map(|(i, v)| v.map(|v| (i, v - level(i, v))))
        .collect();
    by_fit.sort_by(|a, b| descending(a.1, b.1));
    let fit_rank: BTreeMap<usize, usize> = by_fit.iter().enumerate().map(|(place, (i, _))| (*i, place + 1)).collect();

    // every valued player as the room scores him: his value in this room leaves the punted categories out
    let punts: Vec<String> = fit.as_ref().map(FitModel::punts).unwrap_or_default();
    let candidates: Vec<Candidate> = pool
        .entries
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let row = &pool.rows[&v.id];
            let live = pool.live.contains(&v.id);
            let injured_since = new_injury.contains(&v.id);
            let (room_per_game, room_value) = match (v.for_a_team(), v.z_sum) {
                (Some(z), Some(z_sum)) if !punts.is_empty() => {
                    let kept = z_sum - pyfloat::sum(punts.iter().map(|key| z.get(key).copied().unwrap_or(0.0)));
                    let per_game = category_index(req.sport, kept);
                    (per_game, round(per_game * DEFAULT_GAMES, VALUE_DECIMALS))
                }
                _ => (v.value, v.season_value),
            };
            // a basketball value is a game's; any other sport's is told of a season
            let a_game = match req.sport {
                Sport::Nba => room_per_game,
                _ if v.games > 0.0 => room_value / v.games,
                _ => 0.0,
            };
            Candidate {
                id: v.id,
                kind: v.kind,
                value: v.value,
                team: shown_team(v.id, row.team.as_ref()),
                market_rank: person(v.id).and_then(|p| p.rank),
                cv_rank: i + 1,
                season_value: v.season_value,
                z: v.for_a_team(),
                games_projected: live
                    || (pool.projected_gp.get(&v.id).copied().flatten().is_some_and(|g| g != 0) && !injured_since),
                expected_games: v.expected_games,
                share: v.share,
                fit_value: fit_values[i],
                position: primary_of(v.id),
                slots: slots_of(v.id),
                available: !removed.contains(&v.id),
                blocked: caps.blocked(person(v.id)),
                injury: injury_of(v.id),
                new_injury: injured_since,
                live,
                room_per_game,
                room_value,
                a_game,
            }
        })
        .collect();

    // what this roster would bench on its real game nights, measured once on the weeks the league
    // scores: a benched night after the fantasy season ends costs nothing
    let last_scored = pool.schedule.as_ref().and_then(|s| s.window.weeks.iter().max().copied());
    let scored: Vec<&Week> = pool.weeks.iter().filter(|w| last_scored.is_none_or(|last| w.number <= last)).collect();
    let daily = |c: &Candidate| req.sport.plays_daily(c.kind);
    let roster: Vec<congestion::Player> =
        candidates.iter().filter(|c| mine.contains(&c.id) && daily(c)).map(Candidate::in_lineup).collect();
    let own_slots = by_our_names(req.sport, &league.roster_slots);
    let lineup = congestion::build(req.sport, &roster, &own_slots, &scored, scored.len() as i64);

    // every player this roster could still draft, scored for this room
    let league_size = league.league_size.unwrap_or(0);
    let open: Vec<&Candidate> = candidates.iter().filter(|c| c.available && !c.blocked).collect();
    let seats = active_slots(&own_slots);
    let lineup_known = !league.roster_slots.is_empty();
    let bars_by = |key: fn(&Candidate) -> f64| match req.sport.anyones_slot() {
        Some(_) => {
            let (overall, short) = replacement_levels(&candidates, &open, &seats, lineup_known, league_size, key);
            Bars::Line { overall, short }
        }
        None => {
            let starting = active_slots(&lineup_of(req.sport, &league.roster_slots));
            let teams = league.league_size.filter(|n| *n != 0).unwrap_or(DEFAULT_LEAGUE_SIZE);
            let all = candidates.iter().map(|c| (key(c), c.slots.unwrap_or_default(), c.available));
            Bars::Slots { sport: req.sport, levels: levels_of(&starting, teams, all) }
        }
    };
    let bars = bars_by(|c| c.season_value);
    // in the room's own values when it punts: the level moves with a punt as surely as he does
    let room_bars = (!punts.is_empty()).then(|| bars_by(|c| c.room_value));
    let mut terms: Vec<Terms> = open
        .iter()
        .map(|c| {
            let (bar, bar_position) = bars.of_his(c, c.season_value);
            let (room_bar, _) = room_bars.as_ref().unwrap_or(&bars).of_his(c, c.room_value);
            let vorp = round(c.season_value - bar, VALUE_DECIMALS);
            let punted = if punts.is_empty() { 0.0 } else { round((c.room_value - room_bar) - vorp, VALUE_DECIMALS) };
            // injury is priced once: the flat discount is for a player whose games nothing projects
            let injury = match c.injury {
                Some(status) if !c.games_projected => {
                    let cost = -round(injury_penalty(status) * pyfloat::max(c.room_value, 0.0), VALUE_DECIMALS);
                    if cost == 0.0 {
                        0.0
                    } else {
                        cost
                    }
                }
                _ => 0.0,
            };
            let category_fit =
                c.fit_value.map_or(0.0, |fit| round((fit - c.room_per_game) * DEFAULT_GAMES, VALUE_DECIMALS));
            let pen = if daily(c) { lineup.penalty(&c.in_lineup()) } else { congestion::Penalty::takes_turns() };
            Terms {
                c,
                bar,
                room_bar,
                bar_position,
                vorp,
                punts: punted,
                injury,
                category_fit,
                congestion: pen.value,
                congestion_detail: congestion_detail(&pen),
                // one rounding over the rounded terms, added in the order the card lists them
                score: round(vorp + punted + injury + pen.value, VALUE_DECIMALS),
            }
        })
        .collect();
    terms.sort_by(|a, b| {
        descending(a.score, b.score)
            .then(descending(a.c.season_value, b.c.season_value))
            .then(a.c.cv_rank.cmp(&b.c.cv_rank))
    });
    let room_place: BTreeMap<i64, (usize, f64)> =
        terms.iter().enumerate().map(|(place, t)| (t.c.id, (place + 1, t.score))).collect();

    // `espn` needs ranks to order by: without any, the room score orders the cards
    let rank_source = if room.rank_source == "cv" || room.has_market { room.rank_source.as_str() } else { "cv" };
    let mut chosen: Vec<&Terms> = terms.iter().collect();
    if rank_source == "espn" {
        chosen.sort_by(|a, b| {
            let key = |t: &Terms| (t.c.market_rank.is_none(), t.c.market_rank.unwrap_or(0));
            key(a).cmp(&key(b)).then(descending(a.score, b.score))
        });
    }
    let recommendations: Vec<Card> = chosen
        .iter()
        .take(RECOMMENDATION_COUNT)
        .map(|t| card(t, fit.as_ref(), &punts, rank_source, league_size))
        .collect();

    let in_season = req.first_day.is_some();
    // the explanation of the row that priced him: the last one sent for a player sent twice
    let mut parts: BTreeMap<i64, &Value> = live
        .filter(|_| !pool.live.is_empty())
        .into_iter()
        .flat_map(|l| l.rows.iter())
        .map(|r| (r.player_id, &r.parts))
        .collect();
    parts.retain(|_, p| p.as_object().is_some_and(|o| !o.is_empty()));
    let players: Vec<PlayerOut> = pool
        .entries
        .iter()
        .zip(&candidates)
        .enumerate()
        .map(|(i, (v, c))| {
            let row = &pool.rows[&v.id];
            let room = room_place.get(&v.id);
            PlayerOut {
                player_id: v.id,
                cv_rank: c.cv_rank,
                available: c.available,
                value: v.value,
                season_value: v.season_value,
                over: pool.over.get(&v.id).copied(),
                value_source: row.source.to_string(),
                playoff: playoff_of(c.team.as_ref()),
                team: c.team.clone(),
                season_games: v.games,
                fpts_avg: row.fpts_avg,
                season_gp: if in_season { pool.season_gp.get(&v.id).copied() } else { None },
                season_fpts_avg: if in_season { pool.season_fpts.get(&v.id).copied() } else { None },
                market_delta: c.market_rank.map(|rank| rank - c.cv_rank as i64),
                fit_value: c.fit_value,
                fit_rank: fit_rank.get(&i).copied(),
                availability: available_to_me(v.id),
                cap_blocked: c.blocked,
                room_rank: room.map(|(place, _)| *place),
                room_score: room.map(|(_, score)| *score),
                injury_status: c.injury.map(str::to_string),
                categories: v.cats.clone(),
                category_z: v.z.clone(),
                score: v.z_sum,
                live_parts: parts.get(&v.id).map(|p| (*p).clone()),
            }
        })
        .collect();

    // ranked players nothing can value yet (rookies, before projections)
    let market_only: Vec<MarketOnlyOut> = req
        .people
        .iter()
        .filter(|p| p.in_market && !pool.rows.contains_key(&p.player_id) && std::ptr::eq(people[&p.player_id], *p))
        .map(|p| {
            let team = named(&p.current_team);
            MarketOnlyOut {
                player_id: p.player_id,
                playoff: playoff_of(team.as_ref()),
                team,
                availability: available_to_me(p.player_id),
                cap_blocked: caps.blocked(Some(p)),
                injury_status: injury_of(p.player_id).map(str::to_string),
            }
        })
        .collect();

    let count = |source: &str| pool.rows.values().filter(|r| r.source == source).count();
    let playoffs = pool.schedule.as_ref().filter(|s| !s.teams.is_empty()).map(|s| {
        let (games_min, games_max) = s.span();
        PlayoffsOut {
            weeks: s.window.weeks.clone(),
            rounds: s.window.round_weeks.clone(),
            label: s.window.label(),
            source: s.window.source,
            weight: pool.playoff_weight,
            weights: PLAYOFF_WEIGHTS.to_vec(),
            games_min,
            games_max,
            games_mean: round(s.mean_games(), 1),
        }
    });
    let values: BTreeMap<i64, f64> = candidates.iter().map(|c| (c.id, c.value)).collect();
    let drafted: Vec<Drafted> = mine
        .iter()
        .map(|id| Drafted {
            who: Who { player_id: Some(*id), pick: None },
            value: values.get(id).copied().unwrap_or(0.0),
            slots: slots_of(*id),
            primary: primary_of(*id),
        })
        .chain(room.unlisted.iter().map(|pick| Drafted {
            who: Who { player_id: None, pick: Some(*pick) },
            value: 0.0,
            slots: None,
            primary: None,
        }))
        .collect();
    Ok(DraftAnswer {
        lineup: draft_lineup::lineup(req.sport, &league.roster_slots, &league.position_limits, &drafted),
        market_only,
        recommendations,
        rank_source: rank_source.to_string(),
        fit: fit.as_ref().map(|f| FitOut {
            needs: f.needs.clone(),
            punts: punts.clone(),
            pace_source: f.pace_source,
            seats_drafted: f.seats_drafted,
        }),
        congestion: CongestionOut {
            benched_per_week: lineup.benched_per_week(),
            benched_season: lineup.benched_season(),
            season_weeks: if lineup.sample_weeks.is_empty() { 0 } else { lineup.season_weeks },
            slots: lineup.slots.len(),
            stacks: lineup
                .stacks
                .iter()
                .map(|s| StackOut { team: s.team.clone(), count: s.count, player_ids: s.player_ids.clone() })
                .collect(),
            no_team: lineup.no_team.clone(),
            evaluated: if lineup.active() { terms.len() } else { 0 },
            sample_weeks: lineup.sample_weeks.clone(),
        },
        playoffs,
        playoff_weight: pool.playoff_weight,
        in_season: req.first_day.map(|games_from| InSeasonOut {
            games_from,
            model: match &pool.live_meta {
                Some(_) if !req.sport.is_default() => MODEL_SEASONS,
                Some(_) => MODEL_LIVE,
                None => MODEL_IN_SEASON,
            },
            live_as_of: pool.live_meta.as_ref().map(|(as_of, _)| *as_of),
            live_version: pool.live_meta.as_ref().and_then(|(_, version)| version.clone()),
            live: pool.live.len(),
            prior_games: SEASON_PRIOR_GAMES,
            blended: pool.blended,
            season_only: pool.season_only,
            injured_since_projection: new_injury.len(),
        }),
        counts: Counts { pool: pool.entries.len(), projection: count("projection"), baseline: count("baseline") },
        players,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rosters_spots_are_all_given_to_some_kind_of_player() {
        let lineup = [("C", 1), ("P", 1), ("BE", 1)].map(|(slot, n)| (slot.to_string(), n));
        assert_eq!(spots(Sport::Mlb, &lineup, None), [2, 1]);
        assert_eq!(spots(Sport::Mlb, &lineup, Some(5)), [3, 2]);
        let usual = lineup_of(Sport::Mlb, &[]);
        for rounds in 1..30 {
            assert_eq!(spots(Sport::Mlb, &usual, Some(rounds)).iter().sum::<i64>(), rounds);
        }
    }
}
