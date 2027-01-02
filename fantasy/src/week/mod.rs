//! A team's matchup week, worked out on the server: the Week desk's week math, in one place for
//! the desk, the terminal and the `cv` command line.
//!
//! The backend reads the facts (`facts`: the matchup's days, tonight's live overlay, ESPN's board
//! for each day, our verdicts) and sends them with the desk's what-ifs (`WeekAsk`: staged moves,
//! staged drops, a previewed add, the lineup mode). This module works out who is on each roster
//! each day and each game (`source`), then every day's lineup, cells and totals (`grid`), and,
//! when asked, the terminal's layout of it (`terminal`). Nothing here reads a database, ESPN or a
//! clock: the same request gives the same answer.

pub mod board;
pub mod expected;
pub mod facts;
pub mod grid;
pub mod plan;
pub mod source;
pub mod terminal;
pub mod worth;

use std::collections::{BTreeMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{PositionWeights, Scoring, Source, Sport};

use crate::desk::market::FreeAgent;
use crate::scoring::scoring_for;
use crate::valuation::Category;
use crate::Refused;
use board::{normalize, LineupState, Staged};
use facts::Facts;
use grid::{build_week_grid, default_view_day, DayBoard, GridInput, Incoming, Leave, Mode, WeekGrid};
use source::{source_from_facts, WeekSource};
use terminal::{market_player, team_week, TeamWeek, TerminalAsk};
use worth::DayWorth;

/// The code a request the backend never sends is refused with.
pub const BAD: &str = "WEEK_BAD_REQUEST";
/// The code an ask the week can't take is refused with (a day the week doesn't have): the caller's
/// own question, which the backend hands back to it.
pub const BAD_ASK: &str = "WEEK_BAD_ASK";

/// The desk's what-ifs, kept apart from the facts so a caller holding the facts can ask again with
/// new ones. All empty: the week as ESPN holds it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct WeekAsk {
    /// The day the roster column describes; default: today (the last day once the period is over).
    pub view_day: Option<usize>,
    pub mode: Mode,
    /// Each day's staged moves (day index -> player id -> slot id), on that day's board as it
    /// stands once the staged drops have gone.
    pub staged: BTreeMap<usize, Staged>,
    /// Players staged to drop, each gone from his day on.
    pub dropping: Vec<Leave>,
    /// A previewed add, or a stream lane's chain of them (every stretch replaces the same player).
    pub incoming: Vec<Incoming>,
    /// Days autoslot planned whole.
    pub held: Vec<usize>,
}

/// One team's week: its facts and the what-ifs asked of them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct WeekRequest {
    pub facts: Facts,
    pub ask: WeekAsk,
    /// Also lay the week out for the terminal.
    pub terminal: Option<TerminalAsk>,
    /// The market's free agents for the week: with `market`, the terminal's layout names them among its
    /// players (`marketReady`), for an `add` to name.
    pub pool: Vec<FreeAgent>,
    pub market: bool,
    /// What the league scores, as `DeskFacts` has it: by it a game to come is what the sport's model says of it.
    pub categories: Vec<Category>,
    pub weights: BTreeMap<String, f64>,
    pub position_weights: PositionWeights,
}

/// A league's scoring as the sport's model prices it, from what a request says of it: a category league's categories,
/// or a points league's weights. None when it says nothing, or what no league has.
pub(crate) fn scoring_said(
    sport: Sport,
    weights: &BTreeMap<String, f64>,
    position_weights: &PositionWeights,
    categories: &[Category],
    model: &dyn Source,
) -> Option<Scoring> {
    let categories = Some(categories).filter(|c| !c.is_empty());
    if categories.is_none() && weights.is_empty() && position_weights.is_empty() {
        return None;
    }
    scoring_for(sport, weights, position_weights, categories, Some(model), BAD).ok()
}

/// The most free agents a week names: the market's search lists 150.
pub const MAX_POOL: usize = 500;

/// The matchup's week, worked out.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeekAnswer {
    pub source: WeekSource,
    pub grid: WeekGrid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TeamWeek>,
}

/// Each day's board without the players gone by then (`withoutDropped` in the desk's `drops.ts`).
pub fn without_dropped(boards: &[Option<LineupState>], leaves: &[Leave]) -> Vec<Option<LineupState>> {
    boards
        .iter()
        .enumerate()
        .map(|(day, b)| {
            let b = b.as_ref()?;
            let gone: HashSet<i64> = leaves.iter().filter(|x| day >= x.from).map(|x| x.id).collect();
            let mut b = b.clone();
            b.players.retain(|p| !gone.contains(&p.player_id));
            Some(b)
        })
        .collect()
}

/// Today's board (ESPN's today, when it falls in the week), else the first day read.
fn anchor(boards: &[Option<LineupState>], today: Option<usize>) -> Option<&LineupState> {
    today.and_then(|t| boards.get(t)).and_then(Option::as_ref).or_else(|| boards.iter().flatten().next())
}

/// The most seats a board may lay out, every slot's count together (bench and IR included). ESPN's
/// leagues use under 30; the grid builds a row per seat for every day, so a larger board is refused
/// before anything is built.
pub const MAX_BOARD_SEATS: i64 = 64;

/// Refuses facts no league has, before anything is laid out from them.
pub fn check_facts(facts: &Facts) -> Result<(), Refused> {
    let mut boards = facts.boards.iter().flatten().flatten();
    let oversized = |b: &LineupState| {
        b.slots.iter().any(|s| s.count < 0)
            || b.slots.iter().try_fold(0i64, |sum, s| sum.checked_add(s.count)).is_none_or(|n| n > MAX_BOARD_SEATS)
    };
    if boards.any(oversized) {
        return Err(Refused::new(
            BAD,
            format!("a board lays out more than {MAX_BOARD_SEATS} seats, or a slot fewer than none"),
        ));
    }
    Ok(())
}

/// Refuses an ask that names a day the week doesn't have, and facts no league has.
pub fn check(req: &WeekRequest) -> Result<(), Refused> {
    let n = req.facts.week.days.len();
    let ask = &req.ask;
    check_facts(&req.facts)?;
    if req.pool.len() > MAX_POOL {
        return Err(Refused::new(BAD, format!("more than {MAX_POOL} free agents")));
    }
    let bad = |what: &str| Err(Refused::new(BAD_ASK, format!("{what} names a day the week doesn't have")));
    // An empty week's own view is day 0 (what its answer names), so a desk may send that back.
    if ask.view_day.is_some_and(|d| d >= n.max(1)) {
        return bad("view_day");
    }
    if ask.staged.keys().any(|d| *d >= n) || ask.held.iter().any(|d| *d >= n) {
        return bad("a staged or held day");
    }
    if ask.dropping.iter().any(|l| l.from >= n) {
        return bad("a drop");
    }
    // A stretch runs from `from` (a day of the week) up to `until` (exclusive: the week's end at most).
    if ask.incoming.iter().any(|x| x.from.is_some_and(|f| f >= n) || x.until.is_some_and(|u| u > n)) {
        return bad("a previewed player's stretch");
    }
    if ask.incoming.iter().any(|x| x.player.games.len() != n) {
        return Err(Refused::new(BAD_ASK, "a previewed player's games must cover every day of the week"));
    }
    Ok(())
}

/// The week from the facts and the what-ifs. `model`: the sport's model as it stands, for what each game to come holds.
pub fn answer(req: &WeekRequest, model: Option<&dyn Source>) -> Result<WeekAnswer, Refused> {
    check(req)?;
    let facts = &req.facts;
    let ask = &req.ask;
    let raw: Vec<Option<LineupState>> = facts.boards.clone().unwrap_or_default();
    let mut source = source_from_facts(facts, anchor(&raw, facts.today_day), facts.boards.as_deref());
    let worth = model.and_then(|m| {
        let scoring = || scoring_said(source.sport, &req.weights, &req.position_weights, &req.categories, m);
        DayWorth::of(&source, scoring, m)
    });
    let mut incoming = ask.incoming.clone();
    if let Some(worth) = &worth {
        source.each_games(|id, games| worth.lay_over(id, games));
        incoming.iter_mut().for_each(|x| worth.lay_over(x.player.nba_id, &mut x.player.games));
    }
    let boards = without_dropped(&raw, &ask.dropping);
    let none = Staged::new();
    let day_boards: Vec<Option<DayBoard>> = boards
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let staged = |board| normalize(board, ask.staged.get(&i).unwrap_or(&none));
            b.as_ref().map(|board| DayBoard { board, staged: staged(board), carries: None })
        })
        .collect();
    let board = anchor(&boards, facts.today_day);
    let staged = facts
        .today_day
        .and_then(|t| day_boards.get(t))
        .and_then(Option::as_ref)
        .map(|d| d.staged.clone())
        .unwrap_or_default();
    let held: HashSet<usize> = ask.held.iter().copied().collect();
    let grid = build_week_grid(&GridInput {
        source: &source,
        board,
        staged: &staged,
        day_boards: &day_boards,
        incoming: &incoming,
        dropping: &ask.dropping,
        view_day: ask.view_day.unwrap_or_else(|| default_view_day(&source)),
        mode: ask.mode,
        held: &held,
    });
    let terminal = req.terminal.as_ref().map(|t| {
        let mut week = team_week(&source, &grid, &incoming, t);
        if req.market {
            week.players.extend(req.pool.iter().map(|fa| market_player(source.sport, fa)));
            week.market_ready = true;
        }
        week
    });
    Ok(WeekAnswer { source, grid, terminal })
}
