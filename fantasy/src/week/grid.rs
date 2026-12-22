//! A team's week laid out: each day's lineup spot by spot, each player's cell each day, each side's
//! day totals, the score now and the projected finish. Ported from the Week desk's
//! `lib/week-grid.ts` (`buildWeekGrid`), what-ifs and all: each day's staged moves, staged drops, a
//! previewed add or a stream lane's chain of them, the lineup mode and the days autoslot holds.
//!
//! The answer names players by id (`playerId`); the players themselves are in the week's source.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::board::{LineupState, Staged};
use super::source::{PerSide, Ruling, SourcePlayer, StatLine, WeekDay, WeekSource};

/// How days ahead are lined up: as set on ESPN (carried forward) or the best fit for each day's games.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Espn,
    Best,
}

/// A free agent previewed in place of a rostered player (one stretch of a stream lane's chain).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Incoming {
    pub player: SourcePlayer,
    /// The rostered player he would replace.
    pub replaces: i64,
    /// The first day the swap applies (a pickup scheduled ahead); None: an add made now.
    #[serde(default)]
    pub from: Option<usize>,
    /// The day he leaves again (exclusive), for one stretch of a lane; None: he stays.
    #[serde(default)]
    pub until: Option<usize>,
}

/// A player staged to drop, gone from `from` (a day index) on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leave {
    pub id: i64,
    pub from: usize,
}

/// One day's ESPN lineup and the moves staged on it.
#[derive(Clone, Debug, PartialEq)]
pub struct DayBoard<'a> {
    pub board: &'a LineupState,
    pub staged: Staged,
}

/// Everything the grid is built from (`GridInput`).
pub struct GridInput<'a> {
    pub source: &'a WeekSource,
    /// Today's board (the first read one before today), as it stands once staged drops have gone.
    pub board: Option<&'a LineupState>,
    /// Today's staged moves.
    pub staged: &'a Staged,
    /// Each day's own board with its staging, by day index.
    pub day_boards: &'a [Option<DayBoard<'a>>],
    pub incoming: &'a [Incoming],
    pub dropping: &'a [Leave],
    /// The day the roster column describes.
    pub view_day: usize,
    pub mode: Mode,
    /// Days autoslot planned whole: each stands as its board with its staging.
    pub held: &'a HashSet<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CellState {
    None,
    Final,
    Live,
    Upcoming,
    Out,
    Dnp,
}

/// Why a game doesn't count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CellTag {
    Bench,
    Sits,
    Ir,
    Drop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GridCell {
    pub state: CellState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// Points (final / live) or the projection (upcoming).
    pub value: Option<f64>,
    pub opp: Option<String>,
    /// Tip time ("19:30" ET) or the game clock.
    pub note: Option<String>,
    /// The day's NBA date, which the tip is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub counts: bool,
    pub tag: Option<CellTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruling: Option<Ruling>,
}

impl GridCell {
    pub fn none() -> Self {
        GridCell {
            state: CellState::None,
            line: None,
            value: None,
            opp: None,
            note: None,
            date: None,
            counts: false,
            tag: None,
            ruling: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    Player,
    Open,
    Incoming,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridRow {
    pub key: String,
    pub kind: RowKind,
    /// Slot on the selected day: "PG", "UT", "BE", "IR", "—" or "DROP".
    pub slot: String,
    pub slot_id: Option<i64>,
    pub player_id: Option<i64>,
    pub cells: Vec<GridCell>,
    pub total: f64,
    pub staged: bool,
    pub outgoing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayTotal {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
    pub starts: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeatGroup {
    Active,
    Bench,
    Ir,
    Drop,
}

/// One lineup spot: a slot instance (UT has three), a bench spot or an IR spot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotRowDef {
    pub key: String,
    pub slot_id: i64,
    pub slot: String,
    pub group: SeatGroup,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seat {
    pub player_id: i64,
    pub cell: GridCell,
    pub staged: bool,
    pub incoming: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shifted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgoing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<bool>,
}

/// Every day's lineup, spot by spot: `seats[day][row]` is who sits in `slots[row]` that day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyLineups {
    pub slots: Vec<SlotRowDef>,
    pub seats: Vec<Vec<Option<Seat>>>,
    pub board_day: Option<usize>,
    pub editable: Vec<bool>,
    pub as_it_stood: Vec<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeekGrid {
    pub days: Vec<WeekDay>,
    pub view_day: usize,
    pub rows: Vec<GridRow>,
    pub lineups: DailyLineups,
    pub you: Vec<DayTotal>,
    pub opp: Vec<DayTotal>,
    pub now: PerSide<f64>,
    pub projected: PerSide<f64>,
    pub starts_left: PerSide<u32>,
}

/// The daily lineups' row id for a player leaving the roster.
pub const DROP_ROW_ID: i64 = -1;

/// JavaScript's `Math.round(n * 10) / 10`: halves round up, toward +infinity.
pub fn round1(n: f64) -> f64 {
    let x = n * 10.0;
    let f = x.floor();
    (if x - f >= 0.5 { f + 1.0 } else { f }) / 10.0
}

/// The roster column's day until one is picked: today (the last day once the period is over, the
/// first before it starts).
pub fn default_view_day(source: &WeekSource) -> usize {
    use super::source::DayKind;
    source.today_index.unwrap_or_else(|| {
        if !source.days.is_empty() && source.days.iter().all(|d| d.kind == DayKind::Past) {
            source.days.len() - 1
        } else {
            0
        }
    })
}

/// Everyone on your roster on a day still to play: today's roster, then those joining it later.
pub fn week_roster(source: &WeekSource) -> Vec<&SourcePlayer> {
    source.mine.iter().chain(source.arriving.iter()).collect()
}

pub fn build_week_grid(input: &GridInput) -> WeekGrid {
    let _ = (input, HashMap::<i64, i64>::new());
    unimplemented!("the grid's logic lands in the next commit")
}
