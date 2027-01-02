//! A team's week laid out: each day's lineup spot by spot, each player's cell each day, each side's
//! day totals, the score now and the projected finish. Ported from the Week desk's
//! `lib/week-grid.ts` (`buildWeekGrid`), what-ifs and all: each day's staged moves, staged drops, a
//! previewed add or a stream lane's chain of them, the lineup mode and the days autoslot holds.
//!
//! The answer names players by id (`playerId`); the players themselves are in the week's source.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::slots::Slots;
use sport::Sport;

use crate::day::{off_the_bench, DayPlayer};

use super::board::{assignment, normalize, slot_rows, IrMoves, LineupPlayer, LineupState, Staged};
use super::plan::{active_slots, assign_min, recorded_slots, PlanCandidate, PlanSlot};
use super::source::{
    avg_on, costs_on, in_columns, worth_on, DayGame, DayKind, GameStatus, MatchupCategory, PerSide, Ruling,
    SourceOpponent, SourcePlayer, StatLine, WeekDay, WeekSource,
};
use super::worth::{candidates, counted, plan_either, saved, Lined, Stands, Turn};

/// How days ahead are lined up: as set on ESPN (carried forward) or the best fit for each day's games.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "LineupMode")]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Espn,
    Best,
}

/// Whose spot a previewed free agent may have on a day whose lineup is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "PreviewedSeat")]
#[serde(rename_all = "lowercase")]
pub enum Takes {
    /// Whichever is worth most: the user sets the lineup around him himself.
    #[default]
    Best,
    /// An open one, else that of a starter with no game: how a pickup scheduled to start is seated when it
    /// is made. A starter who plays never sits for him, and he stays on the bench when a better player of
    /// yours there would have the spot.
    Idle,
    /// An open one only: nobody moves for him.
    Open,
}

/// A free agent previewed in place of a rostered player (one stretch of a stream lane's chain).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "PreviewedAdd")]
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
    #[serde(default)]
    pub takes: Takes,
}

/// A player staged to drop, gone from `from` (a day index) on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StagedDrop")]
pub struct Leave {
    pub id: i64,
    pub from: usize,
}

/// One day's ESPN lineup and the moves staged on it.
#[derive(Clone, Debug, PartialEq)]
pub struct DayBoard<'a> {
    pub board: &'a LineupState,
    pub staged: Staged,
    /// What the days after it get, when that isn't `staged`: a move to or from IR made once the day's games
    /// have started counts from the next day.
    pub carries: Option<Staged>,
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

/// How a player's day stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CellState {
    None,
    Final,
    Live,
    Upcoming,
    Out,
    Dnp,
    /// His team plays and he isn't expected to: a starting pitcher between two turns. Said only of a sport whose
    /// players take turns.
    #[schemars(extend("x-readers-first" = true))]
    Rests,
}

/// Why a game doesn't count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum CellTag {
    Bench,
    Sits,
    Ir,
    Drop,
    /// A start the league's limit has no room for by then. Said only in a league with one.
    #[schemars(extend("x-readers-first" = true))]
    Limit,
}

/// One player's day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GridCell {
    pub state: CellState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// A category league, a game to come: what he is expected to record in it if he plays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<StatLine>,
    /// Points (final / live) or the projection (upcoming) at his chance to play, as the totals count it.
    pub value: Option<f64>,
    /// A game to come: the chance that he plays it, and his points if he does (`DayGame::odds_in`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f64>,
    #[serde(default, rename = "ifPlays", skip_serializing_if = "Option::is_none")]
    pub if_plays: Option<f64>,
    pub opp: Option<String>,
    /// Tip time ("19:30" ET) or the game clock.
    pub note: Option<String>,
    /// His game is on and he is on the court, as of the last read of it. Left out when he isn't.
    #[serde(default, rename = "onCourt", skip_serializing_if = "std::ops::Not::not")]
    pub on_court: bool,
    /// The day the tip is on: the game's own date where it says one, else the lineup day's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// A game to come: the chance that he starts it, for a pitcher in line to. `value` is at that chance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<f64>,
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
            expected: None,
            value: None,
            chance: None,
            if_plays: None,
            opp: None,
            note: None,
            on_court: false,
            date: None,
            starts: None,
            counts: false,
            tag: None,
            ruling: None,
        }
    }
}

/// What a row holds: a player, an open spot, or a previewed add.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    Player,
    Open,
    Incoming,
}

/// One row of the grid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    /// A category league: his games that count, added up as a day's are (`DayTotal::line`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    pub staged: bool,
    pub outgoing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later: Option<bool>,
}

/// One side's day, in points and starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DayTotal {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
    pub starts: u32,
    /// A category league: what the day comes to stat by stat, its box scores with what is expected of the games
    /// still to finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// How many of the league's categories the side leads on that line, the day taken by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub led: Option<u32>,
    /// What `line` is made of.
    #[serde(skip)]
    pub parts: Option<LineParts>,
}

/// A day's line in its two parts.
#[derive(Clone, Debug, PartialEq)]
pub struct LineParts {
    /// The box scores so far; None before there is one.
    pub played: Option<StatLine>,
    /// What is still expected.
    pub left: StatLine,
    /// A game that counts has begun, whatever its box score says.
    pub begun: bool,
}

impl DayTotal {
    /// The day with its games' lines on it.
    fn with(self, lines: Option<(StatLine, LineParts)>) -> DayTotal {
        let (line, parts) = lines.unzip();
        DayTotal { line, parts, ..self }
    }

    /// Whether a game that counts has begun.
    pub fn has_begun(&self) -> bool {
        self.parts.as_ref().is_some_and(|p| p.begun)
    }

    /// What is still expected of the day; None when something is and nobody can say what.
    pub fn left(&self) -> Option<&StatLine> {
        self.parts.as_ref().map(|p| &p.left)
    }

    /// What the day's box scores have of a stat; None when they don't say. In a sport whose box scores are all
    /// stats, one they have none of is a zero.
    pub fn played(&self, key: &str, sport: Sport) -> Option<f64> {
        match &self.parts.as_ref()?.played {
            Some(played) => played.stat(key).or((!in_columns(sport)).then_some(0.0)),
            None => Some(0.0),
        }
    }

    /// A day in points, with no line.
    pub fn points(actual: Option<f64>, projected: f64, starts: u32) -> DayTotal {
        let projected = Some(round1(projected));
        DayTotal { actual: actual.map(round1), projected, starts, line: None, led: None, parts: None }
    }
}

/// Which part of the lineup a spot is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SeatGroup {
    Active,
    Bench,
    Ir,
    Drop,
}

/// One lineup spot: a slot instance (UT has three), a bench spot or an IR spot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlotRowDef {
    pub key: String,
    pub slot_id: i64,
    pub slot: String,
    pub group: SeatGroup,
}

/// Who sits in a spot on one day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "GridSeat")]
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DailyLineups {
    pub slots: Vec<SlotRowDef>,
    pub seats: Vec<Vec<Option<Seat>>>,
    pub board_day: Option<usize>,
    pub editable: Vec<bool>,
    pub as_it_stood: Vec<bool>,
}

/// A stat the league limits over the matchup, as a side's lineups stand: a baseball league's starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "WeekLimit")]
pub struct LimitUse {
    pub stat: String,
    /// A day that begins with this many used counts no more of it.
    pub most: f64,
    /// What each side has used so far, and what its lineups are expected to use of it from here.
    pub used: PerSide<f64>,
    pub to_come: PerSide<f64>,
}

/// The least of a stat the league asks of a side over the matchup, or it loses categories: a baseball league's outs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "WeekMinimum")]
pub struct MinimumUse {
    pub stat: String,
    pub least: f64,
    /// What each side has so far, and what is expected of its lineups from here.
    pub so_far: PerSide<f64>,
    pub to_come: PerSide<f64>,
}

/// The week laid out: a row per player, a cell per day, and each day's totals.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<MinimumUse>,
    /// The opponent's starts that count for nothing, as the limit is used up by then: whose and when.
    #[serde(skip)]
    pub their_late: HashSet<(i64, usize)>,
}

/// The daily lineups' row id for a player leaving the roster.
pub const DROP_ROW_ID: i64 = -1;

/// JavaScript's `Math.round(n * 10) / 10`: halves round up, toward +infinity. Never `-0.0`, which
/// Rust's sum of no numbers is.
pub fn round1(n: f64) -> f64 {
    let x = n * 10.0;
    let f = x.floor();
    (if x - f >= 0.5 { f + 1.0 } else { f }) / 10.0 + 0.0
}

/// The roster column's day until one is picked: today (the last day once the period is over, the
/// first before it starts).
pub fn default_view_day(source: &WeekSource) -> usize {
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

type Assign = HashMap<i64, i64>;

fn same_assignment(a: &Assign, b: &Assign) -> bool {
    a.len() == b.len() && a.iter().all(|(k, v)| b.get(k) == Some(v))
}

fn open_row(table: &Slots, slot_id: i64, ordinal: usize, day_count: usize) -> GridRow {
    GridRow {
        key: format!("open-{slot_id}-{ordinal}"),
        kind: RowKind::Open,
        slot: table.name(slot_id),
        slot_id: Some(slot_id),
        player_id: None,
        cells: (0..day_count).map(|_| GridCell::none()).collect(),
        total: 0.0,
        line: None,
        staged: false,
        outgoing: false,
        dropped: None,
        later: None,
    }
}

fn game_on(p: &SourcePlayer, day: usize) -> Option<&DayGame> {
    p.games.get(day).and_then(Option::as_ref)
}

fn by_avg_desc(a: &SourcePlayer, b: &SourcePlayer) -> Ordering {
    b.avg.partial_cmp(&a.avg).unwrap_or(Ordering::Equal)
}

/// Those who play on `day` first, then by projection: the day's own where the sport's players take turns.
fn by_game_then_avg(day: usize) -> impl Fn(&&SourcePlayer, &&SourcePlayer) -> Ordering {
    let worth = move |p: &SourcePlayer| game_on(p, day).and_then(|g| g.worth_in(None)).unwrap_or(p.avg);
    let plays = move |p: &SourcePlayer| game_on(p, day).is_some_and(|g| !g.rests);
    move |a, b| plays(b).cmp(&plays(a)).then_with(|| worth(b).partial_cmp(&worth(a)).unwrap_or(Ordering::Equal))
}

// Tie-breaks, far below any real projection: keep a player where he sits, keep a free agent who
// wouldn't score off an active spot, and seat a free agent at a position before the sport's widest slot
// (UT, FLEX). Each is worth less than the one before, so none of them ever costs an extra move.
const STAY: f64 = 0.01;
const BENCH_IF_IDLE: f64 = 0.005;
const WIDE: f64 = 0.002;
const FORBID: f64 = 1e9;

struct SeatInput<'a, 'b> {
    /// The day's lineup as set; updated in place.
    assign: &'b mut Assign,
    incoming: &'a Incoming,
    roster: &'b [&'a SourcePlayer],
    day: usize,
    eligible_of: &'b dyn Fn(&SourcePlayer) -> Vec<i64>,
    /// The sport, and the league's starting slots.
    sport: Sport,
    slots: &'b [PlanSlot],
    ir_ids: &'b HashSet<i64>,
    /// Players whose games have started: they stay where they are.
    locked: &'b HashSet<i64>,
}

/// Seat a previewed free agent where he helps most on a day whose lineup is set: an exact
/// assignment that maximizes the day's projected points, then moves as few players as it can. It
/// only makes room for him: starters may change spots, one may drop to the bench where he takes the
/// spot, but nobody comes off the bench. Returns the players it moved.
fn seat_incoming_best(input: SeatInput) -> HashSet<i64> {
    let SeatInput { assign, incoming, roster, day, eligible_of, sport, slots, ir_ids, locked } = input;
    let table = sport.slots();
    let (bench, ir, flex) = (table.bench(), table.ir(), table.flex());
    let before = assign.clone();
    assign.remove(&incoming.replaces);
    let fa = &incoming.player;
    // On the bench: as whom he is worth the most.
    let value = |p: &SourcePlayer, slot: i64| match game_on(p, day) {
        Some(g) if !g.out && g.status == GameStatus::Scheduled => {
            worth_on(p, day, table.is_active(slot).then(|| table.player_kind(slot)))
        }
        _ => 0.0,
    };

    // In IR on this day (one the day's lineup doesn't place: in IR today).
    let in_ir = |id: i64| match assign.get(&id) {
        Some(slot) => *slot == ir,
        None => ir_ids.contains(&id),
    };
    let movers: Vec<&SourcePlayer> = roster
        .iter()
        .copied()
        .filter(|p| p.id != incoming.replaces && !in_ir(p.id) && !locked.contains(&p.id))
        .chain(std::iter::once(fa))
        .collect();
    let mut held: HashMap<i64, i64> = HashMap::new();
    for (id, slot) in assign.iter() {
        if locked.contains(id) && *slot != ir {
            *held.entry(*slot).or_insert(0) += 1;
        }
    }
    let mut instances: Vec<i64> = Vec::new();
    for sl in slots {
        for _ in held.get(&sl.slot_id).copied().unwrap_or(0)..sl.count {
            instances.push(sl.slot_id);
        }
    }
    instances.extend(std::iter::repeat_n(bench, movers.len()));

    let cost: Vec<Vec<f64>> = movers
        .iter()
        .map(|p| {
            let was = assign.get(&p.id).copied();
            let benched = p.id != fa.id && (was == Some(bench) || was.is_none());
            let eligible = eligible_of(p);
            instances
                .iter()
                .map(|&slot| {
                    if slot != bench {
                        if benched || !eligible.contains(&slot) {
                            return FORBID;
                        }
                        let stay = if was == Some(slot) { STAY } else { 0.0 };
                        let wide = if p.id == fa.id && slot == flex { WIDE } else { 0.0 };
                        return -(value(p, slot) + stay) + wide;
                    }
                    let stay = if was == Some(bench) { STAY } else { 0.0 };
                    let idle = if p.id == fa.id && value(p, bench) == 0.0 { BENCH_IF_IDLE } else { 0.0 };
                    -(stay + idle)
                })
                .collect()
        })
        .collect();

    let pick = assign_min(&cost);
    for (i, p) in movers.iter().enumerate() {
        let slot = pick.get(i).and_then(|&j| instances.get(j).map(|s| (j, *s)));
        match slot {
            Some((j, slot)) if cost[i][j] < FORBID => assign.insert(p.id, slot),
            _ => assign.insert(p.id, bench),
        };
    }
    movers.iter().filter(|p| p.id != fa.id && before.get(&p.id) != assign.get(&p.id)).map(|p| p.id).collect()
}

/// Seat a pickup scheduled ahead as the backend will when it makes him (`ScheduledPickupService`): the
/// spot of the player he replaces, else an open one he can play; on a full lineup, and only if he `takes`
/// an idle starter's, the moves the day's plan starts him with (`day::off_the_bench`). Returns the players
/// it moved.
fn seat_scheduled(input: SeatInput) -> HashSet<i64> {
    let SeatInput { assign, incoming, roster, day, eligible_of, sport, slots, ir_ids, locked } = input;
    let table = sport.slots();
    let (fa, left) = (&incoming.player, assign.remove(&incoming.replaces));
    assign.insert(fa.id, table.bench());
    let plays = game_on(fa, day).is_some_and(|g| !g.out && !g.rests && g.status == GameStatus::Scheduled);
    if !plays || costs_on(fa, day) {
        return HashSet::new();
    }
    let fits = eligible_of(fa);
    let taken = |slot: i64| assign.values().filter(|s| **s == slot).count() as i64;
    let open = |slot: &i64| fits.contains(slot) && slots.iter().any(|s| s.slot_id == *slot && s.count > taken(*slot));
    if let Some(slot) = left.filter(open).or_else(|| slots.iter().map(|s| s.slot_id).filter(open).min()) {
        assign.insert(fa.id, slot);
        return HashSet::new();
    }
    if incoming.takes != Takes::Idle {
        return HashSet::new();
    }
    let there = roster.iter().copied().filter(|p| p.id != incoming.replaces && p.id != fa.id);
    let player = |p: &SourcePlayer| {
        let game = game_on(p, day);
        let off = if ir_ids.contains(&p.id) { table.ir() } else { table.bench() };
        DayPlayer {
            player_id: p.id,
            nba_id: None,
            name: p.name.clone(),
            slot_id: assign.get(&p.id).copied().unwrap_or(off),
            eligible_slot_ids: eligible_of(p),
            has_game: game.is_some(),
            locked: locked.contains(&p.id),
            injured: false,
            game_note: None,
            status: None,
            verdict: None,
            // Today's OUT tag says nothing of a later day: the price has his chance to play in it.
            value: avg_on(p, day),
        }
    };
    let players: Vec<DayPlayer> = there.chain(std::iter::once(fa)).map(player).collect();
    let counts: Vec<(i64, i64)> = slots.iter().map(|s| (s.slot_id, s.count)).collect();
    let moves = off_the_bench(sport, &counts, &players, fa.id);
    assign.extend(moves.iter().copied());
    moves.into_iter().map(|(id, _)| id).filter(|id| *id != fa.id).collect()
}

/// The week as the grid draws it.
pub fn build_week_grid(input: &GridInput) -> WeekGrid {
    build(input, Part::Whole)
}

/// Where your week finishes, and each day of it: the grid's `projected.you` and `you`, with no lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Finish {
    pub week: f64,
    pub days: Vec<DayTotal>,
}

/// The finish without the grid. What a move is worth is asked for every move there is, so this
/// leaves out what only the drawing needs.
pub fn week_finish(input: &GridInput) -> Finish {
    build(input, Part::Totals).finish()
}

impl WeekGrid {
    pub fn finish(&self) -> Finish {
        let points = |d: &DayTotal| DayTotal { line: None, led: None, parts: None, ..*d };
        Finish { week: self.projected.you, days: self.you.iter().map(points).collect() }
    }
}

/// How much of a week to build.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    /// No words in the cells, no spot-by-spot lineups.
    Totals,
}

/// A game, the kind of player its slot is for, if it is a starting one, and how much of what is expected of him
/// there still counts under the league's limit.
type InSlot<'a> = (&'a DayGame, Option<usize>, f64);

fn in_slot(p: &SourcePlayer, day: usize, (kind, share): (Option<usize>, f64)) -> Option<InSlot<'_>> {
    Some((game_on(p, day)?, kind, share))
}

/// Games that count in a category league, added up stat by stat: the box scores with what is expected of those
/// still to finish, and each part by itself. None when something is still to be played and nothing is known of it.
/// Someone the model doesn't know adds nothing beside players it does.
fn lines_of<'a>(games: impl Iterator<Item = InSlot<'a>>, sport: Sport) -> Option<(StatLine, LineParts)> {
    let (mut played, mut left) = (StatLine::NONE, StatLine::NONE);
    let mut box_scores = Vec::new();
    let (mut begun, mut to_play, mut known) = (false, false, false);
    for (g, kind, share) in games.filter(|(g, ..)| !g.out || g.line.is_some()) {
        if let Some(line) = &g.line {
            played.add(line, 1.0);
            box_scores.push(line);
        }
        begun |= g.status != GameStatus::Scheduled || g.line.is_some();
        to_play |= g.status != GameStatus::Final;
        if let Some((expected, chance)) = g.likely(kind) {
            left.add(expected, g.remaining * share * chance);
        }
        known |= g.expected.is_some() || g.expected_by.is_some();
    }
    // Of a stat a box score doesn't have there is only the rest, which isn't the day's.
    let whole = |mut line: StatLine| {
        if in_columns(sport) {
            line.stats.retain(|key, _| box_scores.iter().all(|b| b.stats.contains_key(key)));
            line.min = line.min.filter(|_| box_scores.iter().all(|b| b.min.is_some()));
        }
        line
    };
    let mut line = played.clone();
    line.add(&left, 1.0);
    let (line, played) = (whole(line).rounded(), (!box_scores.is_empty()).then(|| whole(played)));
    (known || !to_play).then_some((line, LineParts { played, left, begun }))
}

fn their_game(o: &SourceOpponent, day: usize) -> Option<&DayGame> {
    o.games.get(day).and_then(Option::as_ref)
}

/// The games he is expected to play of a day's in a slot for a kind of player.
fn games_in(g: &DayGame, kind: Option<usize>) -> f64 {
    g.holds.map_or(1.0, |holds| holds.games(kind))
}

/// How many of the categories each side leads, by a day's lines. A category the box scores have no stat for is
/// nobody's.
fn led(categories: &[MatchupCategory], you: &StatLine, opp: &StatLine, sport: Sport) -> (u32, u32) {
    let on =
        |c: &MatchupCategory, line: &StatLine| if in_columns(sport) { line.stat(&c.key) } else { c.of_counts(line) };
    let ahead = |a: &StatLine, b: &StatLine| {
        let leads = |c: &&MatchupCategory| {
            let (Some(a), Some(b)) = (on(c, a), on(c, b)) else { return false };
            a != b && (a > b) == c.higher_is_better
        };
        categories.iter().filter(leads).count() as u32
    };
    (ahead(you, opp), ahead(opp, you))
}

fn build(input: &GridInput, part: Part) -> WeekGrid {
    let GridInput { source, board, staged, day_boards: day_boards_in, incoming, dropping, view_day, mode, held } =
        *input;
    let table = source.sport.slots();
    let (bench, ir) = (table.bench(), table.ir());
    let days = &source.days;
    let n = days.len();
    let today_index = source.today_index;
    let as_set = mode == Mode::Espn && board.is_some();
    let kind = |day: usize| days[day].kind;

    // A finished day's lineup as it stood (player id -> slot), when the API has it on record.
    let stood: Vec<Option<Assign>> = (0..n)
        .map(|d| {
            if kind(d) != DayKind::Past {
                return None;
            }
            source.past_lineups.you.get(d).and_then(Option::as_ref).map(|s| s.iter().copied().collect())
        })
        .collect();
    let stood_on = |day: usize| stood.get(day).and_then(Option::as_ref);
    // Until the board loads (or when it can't), a day on record still names the league's spots.
    let recorded = if board.is_none() {
        let lineups: Vec<Option<Vec<(i64, i64)>>> =
            (0..n).map(|d| stood_on(d).map(|m| m.iter().map(|(k, v)| (*k, *v)).collect())).collect();
        let refs: Vec<Option<&[(i64, i64)]>> = lineups.iter().map(|l| l.as_deref()).collect();
        recorded_slots(&refs, source.sport, source.active_slot_count)
    } else {
        Vec::new()
    };
    let on_record = !recorded.is_empty();
    let slots = if on_record { recorded } else { active_slots(board, source.sport, source.active_slot_count) };
    let board_by_id: HashMap<i64, &LineupPlayer> =
        board.map(|b| b.players.iter().map(|p| (p.player_id, p)).collect()).unwrap_or_default();
    let no_staging = Staged::new();
    let today_assign: Option<Assign> = board.map(|b| assignment(b, staged));

    // The roster today and the players joining it on a later day.
    let current: Vec<&SourcePlayer> = week_roster(source);
    // Who ESPN has on the roster each unplayed day; a day not read keeps the day before's.
    let mut roster_sets: Vec<Option<HashSet<i64>>> = Vec::with_capacity(n);
    for d in days {
        let own: Option<HashSet<i64>> = if d.kind == DayKind::Past {
            None
        } else {
            source
                .on_roster
                .as_ref()
                .and_then(|r| r.get(d.index))
                .and_then(Option::as_ref)
                .map(|ids| ids.iter().copied().collect())
        };
        let carried = if d.kind == DayKind::Future && d.index > 0 { roster_sets[d.index - 1].clone() } else { None };
        roster_sets.push(own.or(carried));
    }
    // A day the week doesn't have (an empty week's default view) reads as a day not read.
    let rostered = |id: i64, day: usize| roster_sets.get(day).and_then(Option::as_ref).is_none_or(|s| s.contains(&id));
    // Players dropped since a finished day are on that day's lineup, and nowhere else.
    let gone_ids: HashSet<i64> = source.gone.mine.iter().map(|p| p.id).collect();
    let roster: Vec<&SourcePlayer> = current.iter().copied().chain(source.gone.mine.iter()).collect();
    let replaced = incoming.first().map(|x| x.replaces);
    // Staged drops on the roster (a previewed add's own drop is his), and the day each is gone from.
    let mut leaves: Vec<(i64, usize)> = Vec::new();
    for x in dropping {
        if Some(x.id) == replaced || !roster.iter().any(|p| p.id == x.id) {
            continue;
        }
        match leaves.iter_mut().find(|(id, _)| *id == x.id) {
            Some(l) => l.1 = x.from,
            None => leaves.push((x.id, x.from)),
        }
    }
    let leaving = |id: i64| leaves.iter().any(|(l, _)| *l == id);
    let dropped_on = |id: i64, day: usize| leaves.iter().any(|(l, from)| *l == id && day >= *from);
    let less_dropped = |m: &Assign, day: usize| -> Assign {
        if leaves.is_empty() {
            m.clone()
        } else {
            m.iter().filter(|(id, _)| !dropped_on(**id, day)).map(|(k, v)| (*k, *v)).collect()
        }
    };

    // Each day's ESPN lineup: the ones read for it, else `board` on the day it names.
    let board_day_index =
        board.and_then(|b| b.nba_date.as_deref()).and_then(|on| days.iter().position(|d| d.date == on));
    let day_boards: Vec<Option<(&LineupState, &Staged)>> = days
        .iter()
        .map(|d| {
            if let Some(own) = day_boards_in.get(d.index).and_then(Option::as_ref) {
                return Some((own.board, &own.staged));
            }
            let here = match board_day_index {
                Some(i) => d.index == i,
                None => Some(d.index) == today_index,
            };
            match board {
                Some(b) if here => Some((b, staged)),
                _ => None,
            }
        })
        .collect();
    // The lineup as it will stand each day: its own (with its staged moves); a day with no staging
    // of its own that matches the day before inherits that day's staged moves too (ESPN carries an
    // edit forward), unless autoslot holds it; a day not read carries the day before.
    let mut as_set_by_day: Vec<Option<Assign>> = Vec::with_capacity(n);
    // What ESPN holds for each day right now (a day not read: the day before's).
    let mut raw_by_day: Vec<Option<Assign>> = Vec::with_capacity(n);
    {
        let mut prev_raw: Option<Assign> = None;
        let mut prev_eff: Option<Assign> = None;
        let mut of_ir = IrMoves::default();
        for d in days {
            if d.kind == DayKind::Past {
                as_set_by_day.push(None);
                raw_by_day.push(None);
                continue;
            }
            match day_boards[d.index] {
                Some((b, st)) => {
                    let raw = assignment(b, &no_staging);
                    let own_staging = held.contains(&d.index) || !normalize(b, st).is_empty();
                    let carried = match (&prev_raw, &prev_eff) {
                        (Some(pr), Some(pe)) if !own_staging && same_assignment(&raw, &less_dropped(pr, d.index)) => {
                            Some(less_dropped(pe, d.index))
                        }
                        _ => None,
                    };
                    let on = |lineup: &Assign, id: i64| lineup.get(&id).copied();
                    let mut eff = carried.clone().unwrap_or_else(|| assignment(b, st));
                    let moved = of_ir.lay(b, |id| on(&eff, id), |id| on(carried.as_ref()?, id));
                    eff.extend(moved);
                    as_set_by_day.push(Some(eff.clone()));
                    raw_by_day.push(Some(raw.clone()));
                    let carries = day_boards_in.get(d.index).and_then(|own| own.as_ref()?.carries.as_ref());
                    let after = carries.map_or(eff, |carries| assignment(b, carries));
                    of_ir.add(b, d.kind == DayKind::Future, |id| on(&raw, id), |id| on(&after, id));
                    (prev_raw, prev_eff) = (Some(raw), Some(after));
                }
                None => {
                    as_set_by_day.push(match (&prev_eff, &today_assign) {
                        (Some(pe), _) => Some(less_dropped(pe, d.index)),
                        (None, Some(ta)) => Some(less_dropped(ta, d.index)),
                        _ => None,
                    });
                    raw_by_day.push(match (&prev_raw, board) {
                        (Some(pr), _) => Some(less_dropped(pr, d.index)),
                        (None, Some(b)) => Some(less_dropped(&assignment(b, &no_staging), d.index)),
                        _ => None,
                    });
                }
            }
        }
    }
    let view_board = day_boards.get(view_day).copied().flatten();
    // A pending change on `day`: the player sits somewhere other than where ESPN has him.
    let pending_on = |day: usize, id: i64| match (&raw_by_day[day], &as_set_by_day[day]) {
        (Some(raw), Some(eff)) => raw.get(&id).is_some_and(|r| eff.get(&id) != Some(r)),
        _ => false,
    };
    // The roster column follows an ESPN lineup on every day it applies to.
    let board_rows = view_board.is_some() && (as_set || Some(view_day) == today_index);
    let ir_ids: HashSet<i64> = board
        .map(|b| b.players.iter().filter(|p| p.lineup_slot_id == ir).map(|p| p.player_id).collect())
        .unwrap_or_default();
    // In IR on a day: as ESPN has that day set (its own board, or carried), else as today's board has it.
    let ir_on = |id: i64, day: usize| match as_set_by_day.get(day).and_then(Option::as_ref).and_then(|m| m.get(&id)) {
        Some(slot) => *slot == ir,
        None => ir_ids.contains(&id),
    };

    let eligible_of = |p: &SourcePlayer| -> Vec<i64> {
        match board_by_id.get(&p.id) {
            Some(b) => b.eligible_slot_ids.iter().copied().filter(|s| table.is_active(*s)).collect(),
            None => p.eligible.clone(),
        }
    };

    // The previewed free agents, one each (the latest stretch names him).
    let mut incomers: Vec<&SourcePlayer> = Vec::new();
    for x in incoming {
        match incomers.iter_mut().find(|p| p.id == x.player.id) {
            Some(p) => *p = &x.player,
            None => incomers.push(&x.player),
        }
    }
    let pool: Vec<&SourcePlayer> = roster.iter().copied().chain(incomers.iter().copied()).collect();
    // Whether this is a previewed free agent's own entry. He can be on the roster too: dropped after
    // tonight's games began, he is on today's still, and back among the free agents. Then he has two
    // entries, and each day belongs to one of them.
    let coming = |p: &SourcePlayer| incoming.iter().any(|x| std::ptr::eq(&x.player, p));
    let roster_on = |day: usize| -> Vec<&SourcePlayer> {
        match stood_on(day) {
            Some(stood) => roster.iter().copied().filter(|p| stood.contains_key(&p.id)).collect(),
            None => current.iter().copied().filter(|p| rostered(p.id, day) && !dropped_on(p.id, day)).collect(),
        }
    };
    // The stretch in force on a day: a scheduled pickup changes the roster from its day on; a
    // lane's stretch also ends.
    let in_on = |day: usize| -> Option<&Incoming> {
        incoming.iter().find(|x| x.from.is_none_or(|f| day >= f) && x.until.is_none_or(|u| day < u))
    };
    let pool_on = |day: usize| -> Vec<&SourcePlayer> {
        let mut out = roster_on(day);
        if let Some(x) = in_on(day) {
            out.retain(|p| p.id != x.player.id);
            out.push(&x.player);
        }
        out
    };
    let replaced_on = |day: usize| if in_on(day).is_some() { replaced } else { None };
    // Gone from the roster on `day`: staged to drop, or replaced by the previewed add.
    let left_on = |id: i64, day: usize| dropped_on(id, day) || Some(id) == replaced_on(day);
    // Everyone leaving, in the order their drop rows show: the previewed add's, then the staged drops.
    let outgoing: Vec<&SourcePlayer> = replaced
        .into_iter()
        .chain(leaves.iter().map(|(id, _)| *id))
        .filter_map(|id| roster.iter().copied().find(|p| p.id == id))
        .collect();
    let out_ids: HashSet<i64> = outgoing.iter().map(|p| p.id).collect();
    // A player on a day he isn't on the roster: a previewed free agent outside his stretch, or one of
    // yours who has left, or whose day the previewed free agent's own entry has.
    let off_roster = |p: &SourcePlayer, day: usize| {
        let here = in_on(day).map(|x| x.player.id) == Some(p.id);
        if coming(p) {
            return !here;
        }
        kind(day) != DayKind::Past && (here || gone_ids.contains(&p.id) || !rostered(p.id, day))
    };
    // Today, a player whose game has started can't be moved.
    let mut locked_today: HashSet<i64> = HashSet::new();
    if let Some(t) = today_index {
        for p in &current {
            let started = game_on(p, t).is_some_and(|g| g.status != GameStatus::Scheduled);
            if started || board_by_id.get(&p.id).is_some_and(|b| b.locked) {
                locked_today.insert(p.id);
            }
        }
    }
    // Per day: the roster players a previewed free agent moves to fit in.
    let mut shifted_by_day: Vec<HashSet<i64>> = vec![HashSet::new(); n];
    let no_lock: HashSet<i64> = HashSet::new();

    // Where the league limits a stat, what a start is worth goes by the others of the week.
    let dates: Vec<Option<NaiveDate>> = days.iter().map(WeekDay::on).collect();
    let limited = source.limit.as_ref().zip(source.used_on());
    let open = |d: &&WeekDay| d.kind != DayKind::Past;
    // A day's lineup as it is set; none on a day that is planned here.
    let set_on = |day: usize| as_set_by_day[day].as_ref().filter(|_| kind(day) == DayKind::Today || as_set);
    let seat_of = |lineup: &Assign, id: i64| {
        lineup.get(&id).filter(|&&slot| table.is_active(slot)).map(|&slot| table.player_kind(slot))
    };
    let planned = || days.iter().filter(open).any(|d| set_on(d.index).is_none());
    let kept: HashSet<(i64, usize)> = limited.filter(|_| planned()).map_or_else(HashSet::new, |(limit, today)| {
        let mut turns: Vec<Turn> = Vec::new();
        for d in days.iter().filter(open).map(|d| d.index) {
            let set = set_on(d);
            for p in pool_on(d).into_iter().filter(|p| !ir_on(p.id, d) && Some(p.id) != replaced_on(d)) {
                let seat = set.and_then(|lineup| seat_of(lineup, p.id));
                if set.is_some() && seat.is_none() {
                    continue;
                }
                let turn = |on, game| Turn::of(p.id, d, on, game, seat, &eligible_of(p), source.sport);
                turns.extend(dates[d].zip(game_on(p, d)).and_then(|(on, game)| turn(on, game)));
            }
        }
        saved(&counted(&turns, &slots, &limit.you, today))
    });

    // Who is in which slot, per day (a past day: as it stood, when that's on record).
    let mut day_assign: Vec<Option<Assign>> = Vec::with_capacity(n);
    for d in days {
        if d.kind == DayKind::Past {
            day_assign.push(stood_on(d.index).cloned());
            continue;
        }
        if let Some(set_lineup) = set_on(d.index) {
            let mut m = set_lineup.clone();
            if let Some(here) = in_on(d.index) {
                let roster_today = roster_on(d.index);
                let seat = if here.takes == Takes::Best { seat_incoming_best } else { seat_scheduled };
                shifted_by_day[d.index] = seat(SeatInput {
                    assign: &mut m,
                    incoming: here,
                    roster: &roster_today,
                    day: d.index,
                    eligible_of: &eligible_of,
                    sport: source.sport,
                    slots: &slots,
                    ir_ids: &ir_ids,
                    locked: if d.kind == DayKind::Today { &locked_today } else { &no_lock },
                });
            }
            day_assign.push(Some(m));
            continue;
        }
        let out = replaced_on(d.index);
        let players = pool_on(d.index);
        let home = as_set_by_day[d.index].as_ref().or(today_assign.as_ref());
        let stands = |id: i64| Stands {
            starts: home.and_then(|home| home.get(&id)).is_some_and(|slot| table.is_active(*slot)),
            saved: kept.contains(&(id, d.index)),
        };
        let cands: Vec<Vec<PlanCandidate>> = players
            .iter()
            .filter(|p| Some(p.id) != out && !ir_on(p.id, d.index))
            .filter(|p| game_on(p, d.index).is_some_and(|g| !g.out && g.status != GameStatus::Final))
            .map(|p| candidates(p, d.index, eligible_of(p), stands(p.id), source.sport))
            .collect();
        let mut plan = plan_either(&cands, &slots, source.sport);
        // Players who don't play keep their own spot (as set on ESPN for the day) while nobody who
        // plays needs it, as autoslot leaves them; the rest sit.
        let mut used: HashMap<i64, i64> = HashMap::new();
        for slot in plan.values() {
            *used.entry(*slot).or_insert(0) += 1;
        }
        let capacity = |slot: i64| slots.iter().find(|x| x.slot_id == slot).map_or(0, |x| x.count);
        for p in &players {
            if plan.contains_key(&p.id) {
                continue;
            }
            if ir_on(p.id, d.index) {
                plan.insert(p.id, ir);
                continue;
            }
            let own = if Some(p.id) != out { home.and_then(|h| h.get(&p.id).copied()) } else { None };
            let idle = game_on(p, d.index).is_none_or(|g| g.out || g.rests || g.status == GameStatus::Final);
            match own {
                Some(own) if idle && table.is_active(own) && used.get(&own).copied().unwrap_or(0) < capacity(own) => {
                    plan.insert(p.id, own);
                    *used.entry(own).or_insert(0) += 1;
                }
                _ => {
                    plan.insert(p.id, bench);
                }
            }
        }
        day_assign.push(Some(plan));
    }
    // Today's spots for a day with nothing of its own: an unplayed day's lineup, never another
    // finished day's record.
    let unplayed_assign: Option<&Assign> = day_assign
        .iter()
        .enumerate()
        .find(|(i, m)| m.is_some() && kind(*i) != DayKind::Past)
        .and_then(|(_, m)| m.as_ref());

    // The kind of player his slot of a day is for, and the opponent's. None on the bench.
    let kind_on = |id: i64, day: usize| seat_of(day_assign[day].as_ref()?, id);
    let their_kind = |o: &SourceOpponent| table.starting(&o.slot).map(|s| table.player_kind(s));

    // The starts lined up from here, and how likely each is to count when its day comes.
    let in_line = |id: i64, d: usize, game: Option<&DayGame>, seat: Option<usize>| {
        seat.and_then(|seat| Turn::of(id, d, dates[d]?, game?, Some(seat), &[], source.sport))
    };
    let of_mine = |d: &WeekDay| {
        let players = pool_on(d.index).into_iter().filter(|p| !left_on(p.id, d.index));
        players.filter_map(|p| in_line(p.id, d.index, game_on(p, d.index), kind_on(p.id, d.index))).collect::<Vec<_>>()
    };
    let yours = Lined::of(days.iter().filter(open).flat_map(of_mine).collect(), limited.map(|(l, on)| (&l.you, on)));
    // The kind of player his slot of a day is for, and how much of what he adds there still counts.
    let slot_on = |p: &SourcePlayer, day: usize| -> (Option<usize>, f64) {
        let kind = kind_on(p.id, day);
        (kind, game_on(p, day).map_or(1.0, |g| yours.share(p.id, day, g, kind)))
    };
    let adds = |p: &SourcePlayer, d: &WeekDay| {
        let (kind, share) = slot_on(p, d.index);
        worth_on(p, d.index, kind) * share
    };

    let cell_for = |p: &SourcePlayer, d: &WeekDay| -> GridCell {
        let g = game_on(p, d.index);
        let Some(g) = g.filter(|_| !off_roster(p, d.index)) else { return GridCell::none() };
        let base = |state: CellState, value: Option<f64>, counts: bool, tag: Option<CellTag>| {
            let seen = GridCell { state, value, counts, tag, ..GridCell::none() };
            if part == Part::Totals {
                return seen;
            }
            let odds = (state == CellState::Upcoming).then(|| g.odds_in(kind_on(p.id, d.index)));
            let (chance, if_plays) = odds.unwrap_or_default();
            GridCell {
                line: g.line.clone(),
                expected: g.expected_in(kind_on(p.id, d.index)).filter(|_| state == CellState::Upcoming).cloned(),
                chance,
                if_plays,
                opp: g.opp.clone(),
                note: g.time.clone(),
                date: Some(g.date.as_ref().unwrap_or(&d.date).clone()),
                starts: g.starts_in(kind_on(p.id, d.index)).filter(|_| state == CellState::Upcoming),
                ruling: g.ruling.clone(),
                on_court: g.on_court,
                ..seen
            }
        };
        if d.kind == DayKind::Past {
            // As it stood, only the active spots counted; with no record, every game shows as counted.
            let stood = stood_on(d.index);
            let slot = stood.and_then(|s| s.get(&p.id).copied());
            if stood.is_some() && slot.is_none() {
                return GridCell::none();
            }
            let active = slot.is_none_or(|s| table.is_active(s));
            let tag = if active {
                None
            } else if slot == Some(ir) {
                Some(CellTag::Ir)
            } else {
                Some(CellTag::Bench)
            };
            return if g.no_line() {
                base(CellState::Dnp, None, false, tag)
            } else {
                base(CellState::Final, g.fpts, active, tag)
            };
        }
        let rests = !g.out && g.status != GameStatus::Final && g.rests_in(kind_on(p.id, d.index));
        if left_on(p.id, d.index) {
            let state = match g.status {
                _ if rests => CellState::Rests,
                GameStatus::Scheduled => CellState::Upcoming,
                GameStatus::Live => CellState::Live,
                GameStatus::Final if g.no_line() => CellState::Dnp,
                GameStatus::Final => CellState::Final,
            };
            let played = !matches!(state, CellState::Dnp | CellState::Rests);
            let value = played.then(|| g.fpts.unwrap_or_else(|| avg_on(p, d.index)));
            return base(state, value, false, Some(CellTag::Drop));
        }
        let slot = day_assign[d.index].as_ref().and_then(|m| m.get(&p.id).copied());
        let active = slot.is_some_and(|s| table.is_active(s));
        let tag = if active {
            None
        } else if slot == Some(ir) {
            Some(CellTag::Ir)
        } else if d.kind == DayKind::Today || as_set {
            Some(CellTag::Bench)
        } else {
            Some(CellTag::Sits)
        };
        match g.status {
            _ if rests => base(CellState::Rests, None, false, tag),
            GameStatus::Final if g.no_line() => base(CellState::Dnp, None, false, tag),
            GameStatus::Final => base(CellState::Final, g.fpts, active, tag),
            GameStatus::Live => GridCell { note: g.clock.clone(), ..base(CellState::Live, g.fpts, active, tag) },
            GameStatus::Scheduled if g.out => base(CellState::Out, None, false, None),
            GameStatus::Scheduled if active && yours.too_late(p.id, d.index) => base(
                CellState::Upcoming,
                Some(worth_on(p, d.index, kind_on(p.id, d.index))),
                false,
                Some(CellTag::Limit),
            ),
            GameStatus::Scheduled => base(CellState::Upcoming, Some(adds(p, d)), active, tag),
        }
    };

    // What a counting cell adds to the expected finish.
    let expected = |c: &GridCell, p: &SourcePlayer, d: &WeekDay| -> f64 {
        if !c.counts {
            return 0.0;
        }
        match c.state {
            CellState::Final => c.value.unwrap_or(0.0),
            CellState::Live => c.value.unwrap_or(0.0) + adds(p, d) * game_on(p, d.index).map_or(0.0, |g| g.remaining),
            CellState::Upcoming => adds(p, d),
            _ => 0.0,
        }
    };

    let lines = part == Part::Whole && source.scores_categories();
    let row_for = |p: &SourcePlayer, row_kind: RowKind, slot_id: Option<i64>, slot: String| -> GridRow {
        let cells: Vec<GridCell> = days.iter().map(|d| cell_for(p, d)).collect();
        // A player leaving shows what he would have added (struck through on the desk).
        let total: f64 = days
            .iter()
            .zip(&cells)
            .map(|(d, c)| if c.tag == Some(CellTag::Drop) { c.value.unwrap_or(0.0) } else { expected(c, p, d) })
            .sum();
        let added = days.iter().zip(&cells).filter(|(_, c)| c.counts || c.tag == Some(CellTag::Drop));
        let line = lines
            .then(|| lines_of(added.filter_map(|(d, _)| in_slot(p, d.index, slot_on(p, d.index))), source.sport))
            .flatten()
            .map(|l| l.0);
        let staged = board_by_id.contains_key(&p.id) && board_rows && pending_on(view_day, p.id);
        let kind_word = match row_kind {
            RowKind::Player => "player",
            RowKind::Open => "open",
            RowKind::Incoming => "incoming",
        };
        GridRow {
            key: format!("{kind_word}-{}", p.id),
            kind: row_kind,
            slot,
            slot_id,
            player_id: Some(p.id),
            cells,
            total: round1(total),
            line,
            staged,
            outgoing: out_ids.contains(&p.id),
            dropped: leaving(p.id).then_some(true),
            later: None,
        }
    };
    let later_row =
        |p: &SourcePlayer| GridRow { later: Some(true), ..row_for(p, RowKind::Player, None, "—".to_string()) };

    // ---- rows, in the selected day's slot order ----
    let by_id: HashMap<i64, &SourcePlayer> = pool.iter().rev().map(|p| (p.id, *p)).collect();
    let mut rows: Vec<GridRow> = Vec::new();
    let has_row = |rows: &[GridRow], id: i64| rows.iter().any(|r| r.player_id == Some(id));
    if let Some(view_stood) = stood_on(view_day) {
        // A finished day on record: its spots as they stood, read-only. Players added since sit
        // below it; those dropped since are in their spots.
        for s in &slots {
            let mut here: Vec<&SourcePlayer> =
                roster.iter().copied().filter(|p| view_stood.get(&p.id) == Some(&s.slot_id)).collect();
            here.sort_by(|a, b| by_avg_desc(a, b));
            for k in 0..(s.count.max(0) as usize).max(here.len()) {
                rows.push(match here.get(k) {
                    Some(p) => row_for(p, RowKind::Player, Some(s.slot_id), table.name(s.slot_id)),
                    None => open_row(table, s.slot_id, k, n),
                });
            }
        }
        let sat = |slot: i64| -> Vec<&SourcePlayer> {
            let mut out: Vec<&SourcePlayer> =
                roster.iter().copied().filter(|p| view_stood.get(&p.id) == Some(&slot)).collect();
            out.sort_by(by_game_then_avg(view_day));
            out
        };
        for p in sat(bench) {
            rows.push(row_for(p, RowKind::Player, Some(bench), "BE".into()));
        }
        for p in sat(ir) {
            rows.push(row_for(p, RowKind::Player, Some(ir), "IR".into()));
        }
        for p in current.iter().filter(|p| !view_stood.contains_key(&p.id)) {
            rows.push(later_row(p));
        }
    } else if let (true, Some((vb, vst))) = (board_rows, view_board) {
        // The day's lineup as it will stand: its own staged moves or the ones carried into it, with a
        // previewed pickup seated (and anyone he moves).
        let carried: Staged = match day_assign.get(view_day).and_then(Option::as_ref) {
            Some(eff) => vb
                .players
                .iter()
                .filter_map(|p| eff.get(&p.player_id).filter(|s| **s != p.lineup_slot_id).map(|s| (p.player_id, *s)))
                .collect(),
            None => vst.clone(),
        };
        for r in slot_rows(vb, &carried) {
            match r.player.and_then(|id| by_id.get(&id)) {
                Some(p) => rows.push(row_for(p, RowKind::Player, Some(r.slot_id), r.slot.clone())),
                // Empty active slots (and an empty IR spot) stay as rows, so they can be dropped onto.
                None if r.player.is_none() && (table.is_active(r.slot_id) || r.slot_id == ir) => {
                    rows.push(open_row(table, r.slot_id, r.ordinal, n));
                }
                None => {}
            }
        }
        // Rostered players the board doesn't list; those not on that day's roster sit below it.
        for p in &current {
            if has_row(&rows, p.id) {
                continue;
            }
            rows.push(if rostered(p.id, view_day) {
                row_for(p, RowKind::Player, Some(bench), "BE".into())
            } else {
                later_row(p)
            });
        }
    } else {
        let empty = Assign::new();
        let assign = day_assign.get(view_day).and_then(Option::as_ref).or(unplayed_assign).unwrap_or(&empty);
        let gone_today = replaced_on(view_day);
        for s in &slots {
            let mut here: Vec<&SourcePlayer> = pool_on(view_day)
                .into_iter()
                .filter(|p| Some(p.id) != gone_today && assign.get(&p.id) == Some(&s.slot_id))
                .collect();
            here.sort_by(|a, b| by_avg_desc(a, b));
            for k in 0..s.count.max(0) as usize {
                rows.push(match here.get(k) {
                    Some(p) => {
                        let row_kind = if coming(p) { RowKind::Incoming } else { RowKind::Player };
                        row_for(p, row_kind, Some(s.slot_id), table.name(s.slot_id))
                    }
                    None => open_row(table, s.slot_id, k, n),
                });
            }
        }
        let mut benched: Vec<&SourcePlayer> = current
            .iter()
            .copied()
            .filter(|p| !has_row(&rows, p.id) && !ir_on(p.id, view_day) && rostered(p.id, view_day))
            .collect();
        benched.sort_by(by_game_then_avg(view_day));
        for p in benched {
            rows.push(row_for(p, RowKind::Player, Some(bench), "BE".into()));
        }
        for p in current.iter().filter(|p| ir_on(p.id, view_day)) {
            rows.push(row_for(p, RowKind::Player, Some(ir), "IR".into()));
        }
        for p in current.iter().filter(|p| !ir_on(p.id, view_day) && !rostered(p.id, view_day)) {
            rows.push(later_row(p));
        }
    }

    // A previewed free agent sits in the spot the selected day gives him (an open one of that slot
    // when there is one); the player he replaces goes to the bottom, with the players staged to drop.
    for fa in &incomers {
        if rows.iter().any(|r| r.kind == RowKind::Incoming && r.player_id == Some(fa.id)) {
            continue;
        }
        let slot_id =
            day_assign.get(view_day).and_then(Option::as_ref).and_then(|m| m.get(&fa.id).copied()).unwrap_or(bench);
        let active = table.is_active(slot_id);
        let row = row_for(fa, RowKind::Incoming, Some(slot_id), if active { table.name(slot_id) } else { "BE".into() });
        let open =
            if active { rows.iter().position(|r| r.kind == RowKind::Open && r.slot_id == Some(slot_id)) } else { None };
        match open {
            Some(at) => rows[at] = row,
            None => {
                let group = if active { slot_id } else { bench };
                let at = match rows.iter().rposition(|r| r.slot_id == Some(group)) {
                    Some(at) => Some(at + 1),
                    // Above IR, or at the end without an IR row.
                    None => rows.iter().position(|r| r.slot_id == Some(ir)),
                };
                match at {
                    Some(at) => rows.insert(at, row),
                    None => rows.push(row),
                }
            }
        }
    }
    for p in &outgoing {
        if let Some(at) = rows.iter().position(|r| r.player_id == Some(p.id) && r.kind != RowKind::Incoming) {
            let row = rows.remove(at);
            rows.push(GridRow { slot: "DROP".into(), ..row });
        }
    }

    // ---- totals ----
    let player_of = |r: &GridRow| {
        let id = r.player_id?;
        if r.kind == RowKind::Incoming {
            return incomers.iter().copied().find(|p| p.id == id);
        }
        by_id.get(&id).copied()
    };
    let mut you: Vec<DayTotal> = days
        .iter()
        .map(|d| {
            let mut actual = 0.0;
            let mut projected = 0.0;
            let mut starts = 0.0;
            let mut games: Vec<InSlot> = Vec::new();
            for r in &rows {
                let Some(p) = player_of(r) else { continue };
                let c = &r.cells[d.index];
                if !c.counts {
                    continue;
                }
                let game = in_slot(p, d.index, slot_on(p, d.index));
                games.extend(game);
                if matches!(c.state, CellState::Final | CellState::Live) {
                    actual += c.value.unwrap_or(0.0);
                }
                if c.state == CellState::Upcoming {
                    starts += game.map_or(0.0, |(g, kind, _)| games_in(g, kind));
                }
                projected += expected(c, p, d);
            }
            if d.kind == DayKind::Past {
                // With no total from the API: every game that counted that day, whoever the
                // selected day shows.
                let played = || {
                    let cells = roster.iter().map(|p| (*p, cell_for(p, d)));
                    cells.filter(|(_, c)| c.counts && matches!(c.state, CellState::Final | CellState::Live))
                };
                let total = source.past_totals.you.get(d.index).copied().flatten();
                let total = total.unwrap_or_else(|| played().map(|(_, c)| c.value.unwrap_or(0.0)).sum());
                let games = || played().filter_map(|(p, _)| Some((game_on(p, d.index)?, None, 1.0)));
                let games = lines.then(|| lines_of(games(), source.sport));
                return DayTotal::points(Some(total), total, 0).with(games.flatten());
            }
            let actual = (d.kind == DayKind::Today).then_some(actual);
            let games = lines.then(|| lines_of(games.into_iter(), source.sport));
            DayTotal::points(actual, projected, starts.round() as u32).with(games.flatten())
        })
        .collect();

    // The opponent's lineup on a day to come: as set (carried forward), or their best one, approximated as their top
    // projections for each kind of player. `kept`: the starts better left to others.
    let spots: Vec<i64> = (0..table.kinds())
        .map(|kind| slots.iter().filter(|s| table.player_kind(s.slot_id) == kind).map(|s| s.count).sum())
        .collect();
    let their_lineup = |day: usize, kept: &HashSet<(i64, usize)>| -> Vec<(&SourceOpponent, Option<usize>)> {
        let lined_up = || source.opponents.iter().filter(|o| o.active).map(|o| (o, their_kind(o)));
        if kind(day) == DayKind::Today {
            return lined_up().collect();
        }
        if as_set {
            let plays = |o, kind| their_game(o, day).is_some_and(|g| !g.out && !g.rests_in(kind));
            return lined_up().filter(|(o, kind)| plays(o, *kind)).collect();
        }
        // What each may be seated as, and what he adds as it: the most first.
        type Could = Vec<(Option<usize>, f64)>;
        let could = |o: &SourceOpponent| -> Could {
            let Some(g) = their_game(o, day).filter(|g| !g.out) else { return Vec::new() };
            let Some(holds) = g.holds else { return vec![(their_kind(o), o.worth_in(g, their_kind(o)))] };
            let kinds = holds.as_what(kept.contains(&(o.id, day))).into_iter();
            kinds.map(|(kind, night)| (Some(kind), night.expected())).collect()
        };
        let mut healthy: Vec<(&SourceOpponent, Could)> =
            source.opponents.iter().map(|o| (o, could(o))).filter(|(_, could)| !could.is_empty()).collect();
        healthy.sort_by(|(_, a), (_, b)| b[0].1.partial_cmp(&a[0].1).unwrap_or(Ordering::Equal));
        let mut left = spots.clone();
        let mut seat = |could: &Could| {
            could.iter().map(|(kind, _)| *kind).find(|kind| {
                let spot = left.get_mut(kind.unwrap_or(0)).filter(|spot| **spot > 0);
                spot.map(|spot| *spot -= 1).is_some()
            })
        };
        healthy.into_iter().filter_map(|(o, could)| Some((o, seat(&could)?))).collect()
    };
    let their_turns = |lined_up: bool, kept: &HashSet<(i64, usize)>| -> Vec<Turn> {
        let spots: Vec<i64> = slots.iter().map(|s| s.slot_id).collect();
        let of_day = |d: &WeekDay| -> Vec<Turn> {
            if lined_up || as_set || d.kind == DayKind::Today {
                let lineup = their_lineup(d.index, kept).into_iter();
                return lineup.filter_map(|(o, seat)| in_line(o.id, d.index, their_game(o, d.index), seat)).collect();
            }
            let turn = |o: &SourceOpponent| {
                Turn::of(o.id, d.index, dates[d.index]?, their_game(o, d.index)?, None, &spots, source.sport)
            };
            source.opponents.iter().filter_map(turn).collect()
        };
        days.iter().filter(open).flat_map(of_day).collect()
    };
    let nobody = HashSet::new();
    let their_limit = limited.map(|(limit, today)| (&limit.opp, today));
    let they_keep = their_limit.filter(|_| !as_set).map_or_else(HashSet::new, |(limit, today)| {
        saved(&counted(&their_turns(false, &nobody), &slots, limit, today))
    });
    let theirs = Lined::of(their_turns(true, &they_keep), their_limit);
    let mut opp: Vec<DayTotal> = days
        .iter()
        .map(|d| {
            let og = |o| their_game(o, d.index);
            if d.kind == DayKind::Past {
                // With no total from the API: the active spots' points as the day stood (every
                // rostered player's with no record), counting players who have left since.
                let stood = source.past_lineups.opp.get(d.index).and_then(Option::as_ref);
                let played = || {
                    let everyone = source.opponents.iter().chain(&source.gone.opp);
                    let counted = everyone.filter(|o| match stood {
                        Some(s) => s.iter().any(|(id, slot)| *id == o.id && table.is_active(*slot)),
                        None => true,
                    });
                    counted.filter_map(og)
                };
                let total = source.past_totals.opp.get(d.index).copied().flatten();
                let total = total.unwrap_or_else(|| played().map(|g| g.fpts.unwrap_or(0.0)).sum());
                let games = || played().filter(|g| g.status != GameStatus::Scheduled).map(|g| (g, None, 1.0));
                let games = lines.then(|| lines_of(games(), source.sport));
                return DayTotal::points(Some(total), total, 0).with(games.flatten());
            }
            // A start that comes after the limit is used up adds nothing.
            let lineup: Vec<(&SourceOpponent, InSlot)> = their_lineup(d.index, &they_keep)
                .into_iter()
                .filter_map(|(o, kind)| Some((o, og(o)?, kind)))
                .filter(|(o, g, _)| g.status != GameStatus::Scheduled || !theirs.too_late(o.id, d.index))
                .map(|(o, g, kind)| (o, (g, kind, theirs.share(o.id, d.index, g, kind))))
                .collect();
            let (mut actual, mut projected, mut starts) = (0.0, 0.0, 0.0);
            for &(o, (g, kind, share)) in &lineup {
                let adds = o.worth_in(g, kind) * share;
                let scored = if g.status == GameStatus::Scheduled { 0.0 } else { g.fpts.unwrap_or(0.0) };
                actual += scored;
                match g.status {
                    GameStatus::Final => projected += scored,
                    GameStatus::Live => projected += scored + adds * g.remaining,
                    GameStatus::Scheduled if !g.out => {
                        projected += adds;
                        starts += games_in(g, kind);
                    }
                    GameStatus::Scheduled => {}
                }
            }
            let games = lines.then(|| lines_of(lineup.iter().map(|(_, game)| *game), source.sport));
            let actual = (d.kind == DayKind::Today).then_some(actual);
            DayTotal::points(actual, projected, starts.round() as u32).with(games.flatten())
        })
        .collect();
    for (yours, theirs) in you.iter_mut().zip(&mut opp) {
        if let (Some(you), Some(opp)) = (&yours.line, &theirs.line) {
            let (you, opp) = led(&source.categories, you, opp, source.sport);
            (yours.led, theirs.led) = (Some(you), Some(opp));
        }
    }

    // Now = the provider's official score; the finish adds what is still to play.
    let played = |totals: &[DayTotal]| -> f64 {
        totals.iter().zip(days).filter(|(_, d)| d.kind != DayKind::Future).map(|(t, _)| t.actual.unwrap_or(0.0)).sum()
    };
    let now_you = source.you.current.unwrap_or_else(|| played(&you));
    let now_opp = source.opp.current.unwrap_or_else(|| played(&opp));
    let ahead = |totals: &[DayTotal]| -> f64 {
        totals
            .iter()
            .zip(days)
            .map(|(t, d)| match d.kind {
                DayKind::Future => t.projected.unwrap_or(0.0),
                DayKind::Today => t.projected.unwrap_or(0.0) - t.actual.unwrap_or(0.0),
                DayKind::Past => 0.0,
            })
            .sum()
    };
    let projected = PerSide { you: round1(now_you + ahead(&you)), opp: round1(now_opp + ahead(&opp)) };
    if part == Part::Totals {
        return WeekGrid { you, opp, projected, ..WeekGrid::default() };
    }

    // ---- every day's lineup, spot by spot ----
    // Order inside a slot: the day's own ESPN lineup order (or the nearest earlier one).
    let order_of = |day_index: usize| -> HashMap<i64, usize> {
        let mut order = HashMap::new();
        let db = (0..=day_index)
            .rev()
            .find_map(|i| day_boards.get(i).copied().flatten())
            .or_else(|| day_boards.iter().copied().flatten().next());
        if let Some((b, st)) = db {
            let staged = if kind(day_index) == DayKind::Past { &no_staging } else { st };
            for (i, r) in slot_rows(b, staged).iter().enumerate() {
                if let Some(id) = r.player {
                    order.insert(id, i);
                }
            }
        }
        // A previewed free agent who takes the replaced player's seat takes his place in the order too.
        if let (Some(here), Some(rep)) = (in_on(day_index), replaced) {
            if let Some(at) = order.get(&rep).copied() {
                order.insert(here.player.id, at);
            }
        }
        order
    };
    let empty = Assign::new();
    let fallback_assign = today_assign.as_ref().or(unplayed_assign).unwrap_or(&empty);
    // A finished day that isn't on record has today's spots as ESPN holds them: nothing staged changes it.
    let on_espn: Option<Assign> = board.map(|b| assignment(b, &no_staging));
    let by_day: Vec<HashMap<i64, Vec<&SourcePlayer>>> = days
        .iter()
        .map(|d| {
            let fallback = on_espn.as_ref().filter(|_| d.kind == DayKind::Past).unwrap_or(fallback_assign);
            let assign = day_assign[d.index].as_ref().unwrap_or(fallback);
            // Lineups as set keep ESPN's order inside a slot; planned days go by projection.
            let from_board = today_assign.is_some() && (d.kind != DayKind::Future || as_set);
            let board_order = if from_board { order_of(d.index) } else { HashMap::new() };
            let players: Vec<&SourcePlayer> = if d.kind == DayKind::Past {
                roster_on(d.index)
            } else {
                let gone_here = replaced_on(d.index);
                pool_on(d.index).into_iter().filter(|p| Some(p.id) != gone_here).collect()
            };
            let mut groups: HashMap<i64, Vec<&SourcePlayer>> = HashMap::new();
            for p in players {
                let slot = assign.get(&p.id).copied().unwrap_or(if ir_on(p.id, d.index) { ir } else { bench });
                groups.entry(slot).or_default().push(p);
            }
            for list in groups.values_mut() {
                if from_board {
                    let at = |p: &SourcePlayer| board_order.get(&p.id).copied().unwrap_or(999);
                    list.sort_by(|a, b| at(a).cmp(&at(b)).then_with(|| by_avg_desc(a, b)));
                } else {
                    list.sort_by(by_game_then_avg(d.index));
                }
            }
            groups
        })
        .collect();

    let spot_count = |slot_id: i64, capacity: i64| -> usize {
        by_day.iter().map(|g| g.get(&slot_id).map_or(0, Vec::len)).max().unwrap_or(0).max(capacity.max(0) as usize)
    };
    // (definition, ordinal)
    let mut slot_defs: Vec<(SlotRowDef, usize)> = Vec::new();
    let def = |slot_id: i64, k: usize, slot: String, group: SeatGroup, key: String| {
        (SlotRowDef { key, slot_id, slot, group }, k)
    };
    for s in &slots {
        for k in 0..spot_count(s.slot_id, s.count) {
            slot_defs.push(def(s.slot_id, k, table.name(s.slot_id), SeatGroup::Active, format!("{}-{k}", s.slot_id)));
        }
    }
    // With no board, a record says nothing of the bench; the sport's usual lineup does.
    let usual = if board.is_none() && !on_record { source.sport.usual_lineup() } else { Vec::new() };
    let capacity_of = |id: i64| match board {
        Some(b) => b.slots.iter().find(|s| s.slot_id == id).map_or(0, |s| s.count),
        None => usual.iter().find(|(slot, _)| *slot == id).map_or(0, |(_, count)| *count),
    };
    for k in 0..spot_count(bench, capacity_of(bench)) {
        slot_defs.push(def(bench, k, "BE".into(), SeatGroup::Bench, format!("{bench}-{k}")));
    }
    for k in 0..spot_count(ir, capacity_of(ir)) {
        slot_defs.push(def(ir, k, "IR".into(), SeatGroup::Ir, format!("{ir}-{k}")));
    }
    for k in 0..outgoing.len() {
        slot_defs.push(def(DROP_ROW_ID, k, "DROP".into(), SeatGroup::Drop, format!("drop-{k}")));
    }

    let seats: Vec<Vec<Option<Seat>>> = days
        .iter()
        .map(|d| {
            slot_defs
                .iter()
                .map(|(def, k)| {
                    // A player leaving: in his own spot on days already played (and before a
                    // scheduled pickup's day), here from today (or that day) on.
                    if def.group == SeatGroup::Drop {
                        let out = outgoing.get(*k)?;
                        if d.kind == DayKind::Past || !left_on(out.id, d.index) {
                            return None;
                        }
                        return Some(Seat {
                            player_id: out.id,
                            cell: cell_for(out, d),
                            staged: false,
                            incoming: false,
                            shifted: None,
                            outgoing: Some(true),
                            dropped: leaving(out.id).then_some(true),
                        });
                    }
                    let p = by_day[d.index].get(&def.slot_id)?.get(*k)?;
                    let staged = (d.kind != DayKind::Future || as_set) && pending_on(d.index, p.id);
                    Some(Seat {
                        player_id: p.id,
                        cell: cell_for(p, d),
                        staged,
                        incoming: coming(p),
                        shifted: Some(shifted_by_day[d.index].contains(&p.id)),
                        outgoing: None,
                        dropped: None,
                    })
                })
                .collect()
        })
        .collect();
    let board_day = board.and_then(|_| board_day_index.or(today_index));
    // A day can be rearranged when its ESPN lineup is on screen as set: today in either view,
    // later days only in the as-set view.
    let editable: Vec<bool> = days
        .iter()
        .map(|d| d.kind != DayKind::Past && day_boards[d.index].is_some() && (as_set || Some(d.index) == board_day))
        .collect();

    WeekGrid {
        days: days.clone(),
        view_day,
        rows,
        lineups: DailyLineups {
            slots: slot_defs.into_iter().map(|(d, _)| d).collect(),
            seats,
            board_day,
            editable,
            as_it_stood: (0..n).map(|d| stood_on(d).is_some()).collect(),
        },
        now: PerSide { you: round1(now_you), opp: round1(now_opp) },
        projected,
        starts_left: PerSide { you: you.iter().map(|t| t.starts).sum(), opp: opp.iter().map(|t| t.starts).sum() },
        limit: limited.map(|(limit, _)| LimitUse {
            stat: limit.you.stat.clone(),
            most: limit.you.most,
            used: PerSide { you: limit.you.used(), opp: limit.opp.used() },
            to_come: PerSide { you: round1(yours.to_come()), opp: round1(theirs.to_come()) },
        }),
        minimum: source.minimum.as_ref().filter(|_| lines).map(|minimum| {
            let to_come = |days: &[DayTotal]| {
                let left = days.iter().filter_map(DayTotal::left);
                round1(left.filter_map(|day| day.stat(&minimum.stat)).sum())
            };
            MinimumUse {
                stat: minimum.stat.clone(),
                least: minimum.least,
                so_far: PerSide { you: minimum.so_far[0], opp: minimum.so_far[1] },
                to_come: PerSide { you: to_come(&you), opp: to_come(&opp) },
            }
        }),
        their_late: theirs.late().chain(they_keep.iter().copied()).collect(),
        you,
        opp,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn line(pts: f64, tov: f64) -> StatLine {
        StatLine { pts, tov, ..StatLine::NONE }
    }

    fn added(games: &[&DayGame], sport: Sport) -> Option<(StatLine, LineParts)> {
        lines_of(games.iter().map(|g| (*g, None, 1.0)), sport)
    }

    fn game(status: &str, remaining: f64, line: Option<StatLine>, expected: Option<StatLine>) -> DayGame {
        let game = json!({"opp": null, "time": null, "status": status, "fpts": null, "clock": null,
                          "remaining": remaining, "out": false});
        DayGame { line, expected, ..serde_json::from_value(game).unwrap() }
    }

    #[test]
    fn a_game_under_way_has_its_box_score_and_its_share_still_to_play() {
        let live = game("live", 0.25, Some(line(20.0, 3.0)), Some(line(24.0, 4.0)));
        let over = game("final", 0.0, Some(line(10.0, 1.0)), None);
        let (day, parts) = added(&[&live, &over], Sport::Nba).unwrap();
        assert_eq!((day, parts.left), (line(36.0, 5.0), line(6.0, 1.0)));
        assert_eq!((parts.played, parts.begun), (Some(line(30.0, 4.0)), true));
    }

    #[test]
    fn a_game_that_just_tipped_off_has_begun_with_nothing_in_its_box_score() {
        let begun = |g: &DayGame| added(&[g], Sport::Nba).unwrap().1.begun;
        let expected = || Some(line(24.0, 4.0));
        assert!(begun(&game("live", 1.0, Some(line(0.0, 0.0)), expected())));
        assert!(begun(&game("live", 1.0, None, expected())));
        assert!(!begun(&game("scheduled", 1.0, None, expected())));
    }

    #[test]
    fn what_was_played_is_the_box_scores_whatever_the_clock() {
        let makes = |fgm: f64| StatLine { fgm, ..StatLine::NONE };
        for seconds in 0..=2880 {
            let live = game("live", f64::from(seconds) / 2880.0, Some(makes(5.0)), Some(makes(9.0)));
            let day = DayTotal::points(None, 0.0, 0).with(added(&[&live], Sport::Nba));
            assert_eq!(day.played("fgm", Sport::Nba), Some(5.0), "{seconds} s left");
        }
    }

    #[test]
    fn minutes_a_box_score_lacks_are_not_a_zero() {
        let with = |min: Option<f64>| Some(StatLine { min, ..line(10.0, 0.0) });
        let day = |games: [&DayGame; 2]| added(&games, Sport::Nba).unwrap().0.min;
        let (known, unknown) = (game("final", 0.0, with(Some(31.0)), None), game("final", 0.0, with(None), None));
        assert_eq!((day([&known, &known]), day([&known, &unknown])), (Some(62.0), None));
    }

    #[test]
    fn a_day_nobody_can_project_has_no_line() {
        let unknown = game("scheduled", 1.0, None, None);
        assert_eq!(added(&[&unknown], Sport::Nba), None);
        // One player the model doesn't know leaves the others' lines.
        let known = game("scheduled", 1.0, None, Some(line(24.0, 4.0)));
        assert_eq!(added(&[&unknown, &known], Sport::Nba).unwrap().0, line(24.0, 4.0));
    }

    #[test]
    fn a_stat_the_box_scores_lack_is_left_out_of_a_day_under_way() {
        let with = |pts: f64, stats: &[(&str, f64)]| StatLine {
            stats: stats.iter().map(|(key, x)| (key.to_string(), *x)).collect(),
            ..line(pts, 0.0)
        };
        let ahead = game("scheduled", 1.0, None, Some(with(20.0, &[("oreb", 2.0), ("fg3a", 5.0)])));
        let over = game("final", 0.0, Some(with(10.0, &[("fg3a", 4.0)])), None);
        let (day, parts) = added(&[&ahead, &over], Sport::Nba).unwrap();
        assert_eq!(day, with(30.0, &[("fg3a", 9.0)]));
        assert_eq!(parts.left.stat("oreb"), Some(2.0));
        // In a sport whose box scores are all stats, one he has none of is a zero.
        assert_eq!(added(&[&ahead, &over], Sport::Mlb).unwrap().0.stat("oreb"), Some(2.0));
    }

    #[test]
    fn fewer_turnovers_lead_and_a_level_category_is_nobodys() {
        let category = |key: &str, higher_is_better: bool| MatchupCategory {
            key: key.to_string(),
            label: key.to_string(),
            higher_is_better,
            is_rate: false,
            made_of: None,
        };
        let categories = [category("pts", true), category("reb", true), category("tov", false)];
        assert_eq!(led(&categories, &line(100.0, 12.0), &line(90.0, 9.0), Sport::Nba), (1, 1));
    }
}
