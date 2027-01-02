//! The facts a team's week is worked out from, as the backend reads them: the same answers the
//! Week desk read from the API in the browser (the backend's `schemas/matchup.py`,
//! `schemas/lineup_editor.py` and `schemas/availability.py`), in their own snake_case fields.
//! Only the fields the week reads are named; the rest are ignored.
//!
//! A day is a lineup day. In football that is a whole week, filed under the Tuesday it opens on, so a
//! game there says its own date (`game_date`). A player's box score has basketball's columns; any other
//! sport's is in `stats`, by the sport's own keys.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use sport::Sport;

use super::source::PerSide;
use crate::categories::Base;
use crate::limits::{Limit, Minimum};

/// The backend's answers write every field they have, so a player without a box score comes with a null.
fn null_is_none<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeMap<String, f64>, D::Error> {
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

/// Everything the week reads: the matchup's days, tonight's live overlay (or the plain matchup
/// when live could not answer), ESPN's board for today and for each later day, and our verdicts.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "WeekFacts")]
#[serde(default)]
pub struct Facts {
    /// The sport the league plays; basketball when it isn't said. Read for a week with no board: a
    /// board says its own.
    pub sport: Sport,
    /// `GET /matchups/week/{team}`: every day of the period for both sides.
    pub week: WeeklyMatchup,
    /// `GET /matchups/live/{team}`: both rosters with tonight's box scores and the official score.
    pub live: Option<Matchup>,
    /// `GET /matchups/current/{team}`: the same rosters without the live overlay, read only when
    /// live failed.
    pub matchup: Option<Matchup>,
    /// ESPN's board for each day by day index (`GET /teams/{team}/lineup`, today's and the later
    /// days'); None for a day not read. Omitted (Yahoo, the demo): today's roster stands for every day.
    pub boards: Option<Vec<Option<LineupState>>>,
    /// The day index of ESPN's today, when it falls in this week: its board anchors the lineup
    /// (slots, eligibility). Without it, the first day read does.
    pub today_day: Option<usize>,
    /// Our availability verdicts on both rosters over the days left.
    pub verdicts: Vec<Verdict>,
}

impl Facts {
    /// The sport the week is worked out in: its boards' own, else the one it says.
    pub fn sport(&self) -> Sport {
        self.boards.iter().flatten().flatten().next().map_or(self.sport, |board| board.sport)
    }
}

/// Every day of the matchup period, for both sides.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct WeeklyMatchup {
    pub matchup_period: i64,
    pub days: Vec<DailyMatchup>,
    /// How a finished week ended: its names, scores and categories, with no live or current matchup.
    #[serde(rename = "final")]
    pub ended: Option<WeekFinal>,
}

/// A finished week's result.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct WeekFinal {
    pub your_team_name: String,
    pub opponent_team_name: String,
    pub your_score: f64,
    pub opponent_score: f64,
    /// "points" or "categories".
    pub scoring_format: String,
    pub category_comparison: Option<CategoryComparison>,
}

/// One day of the matchup, for both sides.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct DailyMatchup {
    /// YYYY-MM-DD
    pub date: String,
    /// "past", "today" or "future".
    pub day_type: String,
    /// "Mon"
    pub day_of_week: String,
    pub day_index: i64,
    pub your_team: DailyTeam,
    pub opponent_team: DailyTeam,
}

/// One side's day.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct DailyTeam {
    pub team_name: String,
    pub total_fpts: Option<f64>,
    pub roster: Vec<DayEntry>,
    /// "snapshot", "provider_history" or "current".
    pub roster_source: Option<String>,
}

/// One player on one side's day: a finished day's box score (`had_game`) or a later day's
/// schedule (`has_game`). Both kinds share this one shape; `had_game` tells them apart.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct DayEntry {
    pub player_id: i64,
    /// The id our own tables know him by: his NBA id, or in football his ESPN one.
    pub nba_player_id: Option<i64>,
    pub name: String,
    pub team: String,
    pub position: String,
    /// Set on a finished day's entry only.
    pub had_game: Option<bool>,
    pub lineup_slot_id: Option<i64>,
    pub injury_status: Option<String>,
    pub fpts: Option<f64>,
    pub pts: Option<f64>,
    pub reb: Option<f64>,
    pub ast: Option<f64>,
    pub stl: Option<f64>,
    pub blk: Option<f64>,
    pub tov: Option<f64>,
    pub min: Option<f64>,
    pub fgm: Option<f64>,
    pub fga: Option<f64>,
    pub fg3m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fg3a: Option<f64>,
    pub ftm: Option<f64>,
    pub fta: Option<f64>,
    /// His box score in a sport other than basketball: "pass_yds", "rush_td".
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "null_is_none")]
    pub stats: BTreeMap<String, f64>,
    /// Set on a later day's entry only.
    pub has_game: Option<bool>,
    // These two are on every entry with a game: today's has the finished shape before the tip too.
    pub opponent: Option<String>,
    pub game_time_et: Option<String>,
    /// YYYY-MM-DD: the date his game is on, where a day covers more than one. None: the day's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_date: Option<String>,
    /// What the day holds for him in a slot for each kind of player, from an asker whose players no model knows: the
    /// sample week's. Empty: the sport's model is asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<DayHeld>,
}

/// What a day holds for a player in a slot for one kind of player.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct DayHeld {
    /// The kind of player the slot is for, by its place among his sport's: 0 a hitter, 1 a pitcher.
    pub kind: usize,
    /// What a game of his is worth there, and how many he is expected to play.
    pub value: f64,
    pub chance: f64,
    /// The chance that he starts, for a pitcher.
    pub starts: f64,
}

impl DayEntry {
    /// A finished day's entry (a box score or none), not a later day's schedule.
    pub fn is_past(&self) -> bool {
        self.had_game.is_some()
    }

    /// Something was recorded of him: he played.
    pub fn has_line(&self) -> bool {
        self.fpts.is_some() || !self.stats.is_empty()
    }
}

/// `/matchups/live` or `/matchups/current`: both rosters, live's rows carrying tonight's box score.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct Matchup {
    pub your_team: MatchupTeam,
    pub opponent_team: MatchupTeam,
    /// Live only: the one day its box scores are from, or in football any date of their week.
    pub game_date: Option<String>,
    pub scoring_format: Option<String>,
    pub category_comparison: Option<CategoryComparison>,
    /// The most of a stat a side may use in it, and the least of one it has to reach: a baseball league's starts and
    /// innings. None where the league has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<MatchupLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<MatchupMinimum>,
}

/// What a side has used of a stat its league limits.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct StatUse {
    /// On the matchup's days before today.
    pub before: f64,
    pub today: f64,
}

/// The most of a stat each side may use in the matchup (`limits::Limit`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct MatchupLimit {
    pub stat: String,
    pub label: String,
    pub most: f64,
    pub you: StatUse,
    pub opponent: StatUse,
}

impl MatchupLimit {
    pub fn both_sides(&self) -> PerSide<Limit> {
        let of =
            |used: StatUse| Limit { stat: self.stat.clone(), most: self.most, before: used.before, today: used.today };
        PerSide { you: of(self.you), opp: of(self.opponent) }
    }
}

/// The least of a stat each side has to reach in the matchup (`limits::Minimum`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct MatchupMinimum {
    pub stat: String,
    pub label: String,
    pub least: f64,
    /// What each side has so far.
    pub you: f64,
    pub opponent: f64,
    /// The categories a side that ends short of it loses.
    pub loses: Vec<String>,
}

impl MatchupMinimum {
    pub fn both_sides(&self) -> Minimum {
        Minimum {
            stat: self.stat.clone(),
            least: self.least,
            so_far: [self.you, self.opponent],
            loses: self.loses.clone(),
        }
    }
}

/// One side of the matchup.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct MatchupTeam {
    pub team_name: String,
    pub current_score: Option<f64>,
    pub roster: Vec<MatchupPlayer>,
    /// A category league: its totals so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Base>,
}

/// A player on a side's roster.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct MatchupPlayer {
    pub player_id: i64,
    pub nba_player_id: Option<i64>,
    pub name: String,
    pub team: String,
    pub position: String,
    pub lineup_slot: Option<String>,
    pub avg_points: Option<f64>,
    pub injury_status: Option<String>,
    pub live: Option<LiveStats>,
}

/// A player's box score tonight.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct LiveStats {
    pub live_fpts: f64,
    pub live_pts: f64,
    pub live_reb: f64,
    pub live_ast: f64,
    pub live_stl: f64,
    pub live_blk: f64,
    pub live_tov: f64,
    pub live_min: f64,
    pub live_fgm: f64,
    pub live_fga: f64,
    pub live_fg3m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_fg3a: Option<f64>,
    pub live_ftm: f64,
    pub live_fta: f64,
    /// His box score in a sport other than basketball, as `DayEntry` has it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "null_is_none")]
    pub stats: BTreeMap<String, f64>,
    /// 1 scheduled, 2 in progress, 3 final.
    pub game_status: i64,
    pub period: Option<i64>,
    pub game_clock: Option<String>,
    /// On the court when his game was last read.
    pub on_court: bool,
}

/// The matchup's categories, side against side.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct CategoryComparison {
    pub items: Vec<CategoryItem>,
}

/// One category, side against side.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct CategoryItem {
    pub key: String,
    pub label: String,
    pub you: f64,
    pub opp: f64,
    pub higher_is_better: bool,
    pub is_rate: bool,
}

/// ESPN's lineup for one day.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LineupState {
    /// The sport whose slot ids it is in; basketball when it isn't said.
    pub sport: Sport,
    /// The ESPN day this board is for.
    pub nba_date: Option<String>,
    pub scoring_period_id: Option<i64>,
    /// The first tip on the whole slate that day ("19:00", Eastern).
    pub first_game_time_et: Option<String>,
    /// YYYY-MM-DD: the date that tip is on, where a day covers more than one. None: the board's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_game_date: Option<String>,
    /// Whether ESPN takes changes for this team now, and why it doesn't.
    pub can_write: bool,
    pub write_blocked_reason: Option<String>,
    /// Id-keyed ("11": 3).
    pub slot_counts: BTreeMap<String, i64>,
    /// Ordered rows for rendering.
    pub slots: Vec<LineupSlotDef>,
    pub players: Vec<LineupPlayer>,
    /// ESPN's version of the board's seating: a write made on it names it, and ESPN refuses one made
    /// on a board that moved since. Absent from the desk's sample and from boards made in tests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roster_version: Option<String>,
}

/// One kind of lineup slot, and how many there are.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LineupSlotDef {
    pub slot_id: i64,
    pub slot: String,
    pub count: i64,
}

/// A player on the board, and the slot he is in.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct LineupPlayer {
    pub player_id: i64,
    pub nba_player_id: Option<i64>,
    pub name: String,
    pub team: String,
    pub lineup_slot_id: i64,
    pub eligible_slot_ids: Vec<i64>,
    pub injured: bool,
    pub injury_status: Option<String>,
    pub has_game_today: bool,
    pub opponent: Option<String>,
    pub game_time_et: Option<String>,
    /// YYYY-MM-DD: the date his game is on, where a day covers more than one. None: the board's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_date: Option<String>,
    pub game_started: bool,
    /// He can't be moved: his game has started, or ESPN locked him.
    pub locked: bool,
    pub avg_points: f64,
    pub live_season: Option<f64>,
    pub live_night: Option<f64>,
}

/// Our verdict on one player's game (`schemas/availability.py`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct Verdict {
    pub nba_player_id: i64,
    /// YYYY-MM-DD: the game's own date, or the lineup day it falls in.
    pub game_date: String,
    /// out, doubtful, questionable, day_to_day, probable or available.
    pub verdict: String,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
    pub expected_return: Option<String>,
    /// ISO instant.
    pub changed_at: Option<String>,
}
