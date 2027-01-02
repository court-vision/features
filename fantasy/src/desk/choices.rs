//! What the user has staged on the Week desk, and what each press does to it.
//!
//! The browser keeps the choices and sends them with every ask, and with a press sends the act beside
//! them: the server works out the staging it leaves (a swap's other half, the moves a drop takes back, a
//! planned week) and gives the new choices back with the week they make. The rules live here once, and
//! two tabs never share a state on the server.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::autoslot::{best_day_staging, fill_open_spots, idle_today, plan_days, unstage_held, whole_lineup};
use super::state::Desk;
use super::today::{stage_all, stage_row, unstage_row};
use crate::lineup_rules::stage_moves;
use crate::roster_rules::unstage_from;
use crate::week::board::{normalize, slot_of, Staged};
use crate::week::grid::Mode;

/// Everything staged on the desk, none of it on ESPN yet.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct Choices {
    /// Each day's staged moves (day index -> player -> slot). A held day's names every player.
    pub staged: BTreeMap<usize, Staged>,
    /// The days autoslot planned whole: each keeps its plan, whatever an earlier day's edit carries in.
    pub held: BTreeSet<usize>,
    /// The places held days' plans had for the players whom an earlier day's IR move puts elsewhere (day index ->
    /// player -> slot). They have them back once that move is taken back.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub before_ir: BTreeMap<usize, Staged>,
    /// The players staged to drop now, in the order they were.
    pub drops: Vec<i64>,
    /// The add (and the drop it makes) kept in the tray.
    pub add: Option<AddPick>,
    /// The lineups on screen: as set on ESPN, or each day's best.
    pub mode: Mode,
    /// The player view's day; the desk's own when none is picked.
    pub view_day: Option<usize>,
}

impl Choices {
    /// Every day they name.
    pub fn days(&self) -> impl Iterator<Item = usize> + '_ {
        let from = self.add.and_then(|a| a.from);
        self.staged.keys().chain(&self.held).copied().chain(from).chain(self.view_day)
    }

    /// Nothing is staged on a day any more.
    pub fn let_go(&mut self, day: usize) {
        self.staged.remove(&day);
        self.held.remove(&day);
        self.before_ir.remove(&day);
    }
}

/// A free agent picked up: kept in the tray, or previewed under the pointer.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(default)]
pub struct AddPick {
    pub player: i64,
    /// Who leaves for him; none into an open spot.
    pub drop: Option<i64>,
    /// The day it is scheduled for; none made now.
    pub from: Option<usize>,
    /// Scheduled, he stays on the bench of a full lineup, where he would start over a starter with no game.
    pub bench: bool,
    /// The staged drop it took over by dropping the same player, given back when it is let go.
    pub took: Option<i64>,
}

/// One press on the desk.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "DeskAct")]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Act {
    /// Lineup moves on a day: a drag, the move menu.
    Move { day: usize, moves: Vec<(i64, i64)> },
    /// One player's move taken back.
    Unmove { day: usize, player: i64 },
    /// Everything staged on a day let go.
    Clear { day: usize },
    /// One of today's moves staged, by its row's id.
    Row { id: String },
    /// One of today's moves taken back.
    Unrow { id: String },
    /// Every one of today's moves that fits staged together.
    Rows,
    /// Plan these days, and hold them. `today` is the backend's own fill of today's lineup, which knows
    /// ESPN's locks; without it today is left alone.
    Autoslot { days: Vec<usize>, today: Option<Vec<(i64, i64)>> },
    /// A drop staged.
    Drop { player: i64 },
    /// A staged drop taken back.
    Undrop { player: i64 },
    /// Keep an add in the tray, or let the one there go.
    Add { pick: Option<AddPick> },
    /// What a send made: those days' moves, those drops (the one an add rode on among them), the add.
    Sent { days: Vec<usize>, drops: Vec<i64>, add: bool },
    /// Let go of everything.
    Reset,
}

impl Act {
    /// Every day it names.
    pub fn days(&self) -> Vec<usize> {
        match self {
            Act::Move { day, .. } | Act::Unmove { day, .. } | Act::Clear { day } => vec![*day],
            Act::Autoslot { days, .. } | Act::Sent { days, .. } => days.clone(),
            Act::Add { pick } => pick.and_then(|p| p.from).into_iter().collect(),
            _ => Vec::new(),
        }
    }
}

/// The choices after an act, and the days autoslot changed.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Acted {
    pub choices: Choices,
    pub changed: Vec<usize>,
}

/// What an act leaves staged. One that names a day, a player or a row the desk doesn't have changes
/// nothing: the board moved on under the press, and the answer shows where it stands.
pub fn apply(desk: &Desk, act: &Act) -> Acted {
    let mut next = desk.choices.clone();
    let mut changed = Vec::new();
    match act {
        Act::Move { day, moves } => {
            if let Some(b) = desk.board(*day) {
                set_day(desk, &mut next, *day, &stage_moves(b, &desk.shown(*day), moves));
            }
        }
        Act::Unmove { day, player } => {
            if let Some(b) = desk.board(*day) {
                set_day(desk, &mut next, *day, &unstage_held(b, desk.before(*day), &desk.shown(*day), *player));
            }
        }
        Act::Clear { day } => next.let_go(*day),
        Act::Row { id } | Act::Unrow { id } => {
            let on = matches!(act, Act::Row { .. });
            if let (Some((day, b)), Some(row)) = (desk.today_board(), desk.facts.moves.iter().find(|r| r.id == *id)) {
                let staged = desk.staging(day);
                if let Some(pick) = row.add() {
                    pick_up(desk, &mut next, on.then_some(pick));
                } else if on && row.stages() {
                    set_day(desk, &mut next, day, &stage_row(b, staged, row));
                } else if row.stages() {
                    set_day(desk, &mut next, day, &unstage_row(b, staged, row, &desk.facts.moves));
                }
            }
        }
        Act::Rows => {
            if let Some((day, b)) = desk.today_board() {
                set_day(desk, &mut next, day, &stage_all(b, desk.staging(day), &desk.facts.moves).0);
            }
        }
        Act::Autoslot { days, today } => {
            let filled: Option<Staged> = today.as_ref().map(|slots| slots.iter().copied().collect());
            let kept = desk.starts_kept(filled.as_ref().filter(|_| desk.today.is_some_and(|t| days.contains(&t))));
            let plan = plan_days(&desk.carry(), days, |day, b| {
                if Some(day) != desk.today {
                    return Some(best_day_staging(b, &desk.source, day, &kept));
                }
                Some(fill_open_spots(b, &normalize(b, filled.as_ref()?), idle_today))
            });
            (next.staged, next.held, changed) = (plan.staged, plan.held, plan.changed);
            // The best view shows no day's staging: a planned day is read as it will be set.
            next.mode = Mode::Espn;
        }
        Act::Drop { player } => {
            if !next.drops.contains(player) && desk.drop_refusal(*player).is_none() {
                take_back(desk, &mut next, *player);
                next.drops.push(*player);
            }
        }
        Act::Undrop { player } => next.drops.retain(|id| id != player),
        Act::Add { pick } => {
            if pick.is_none_or(|p| desk.free_agent(p.player).is_some()) {
                pick_up(desk, &mut next, *pick);
            }
        }
        Act::Sent { days, drops, add } => {
            days.iter().for_each(|&day| made(desk, &mut next, day));
            // The drop an add rode on is among them: the boards read since the send no longer say which it was.
            next.drops.retain(|id| !drops.contains(id));
            if *add {
                next.add = None;
            }
        }
        Act::Reset => {
            let Choices { mode, view_day, .. } = next;
            next = Choices { mode, view_day, ..Choices::default() };
        }
    }
    remember(desk, &mut next);
    Acted { choices: next, changed }
}

/// A day that is held from this press on was planned on the lineup carried into it. Whom an IR move has in that
/// one goes back to his own place with the move. And who waited for his place waits no more once the press has
/// found him another.
fn remember(desk: &Desk, next: &mut Choices) {
    for (day, places) in &mut next.before_ir {
        let (was, is, set) = (desk.choices.staged.get(day), next.staged.get(day), desk.ir_set_before(*day));
        let at = |plan: Option<&Staged>, id: &i64| plan.and_then(|plan| plan.get(id).copied());
        places.retain(|id, _| set.contains(id) || at(was, id) == at(is, id));
    }
    for &day in next.held.difference(&desk.choices.held) {
        let (Some(b), Some(plan)) = (desk.board(day), next.staged.get(&day)) else { continue };
        let (ir, set) = (b.sport.slots().ir(), desk.ir_set_before(day));
        for p in b.players.iter().filter(|p| set.contains(&p.player_id)) {
            if (slot_of(p, plan) == ir) != (p.lineup_slot_id == ir) {
                next.before_ir.entry(day).or_default().insert(p.player_id, p.lineup_slot_id);
            }
        }
    }
}

/// A day was sent. The plans of the days after it keep what its IR moves put in them: those are on ESPN.
fn made(desk: &Desk, next: &mut Choices, day: usize) {
    if let (Some(sent), Some(b)) = (next.staged.get(&day), desk.board(day)) {
        let ir = b.sport.slots().ir();
        for (later, places) in next.before_ir.range_mut(day + 1..) {
            let plan = next.staged.get(later);
            let has_it = |id: &i64| plan.and_then(|plan| Some((plan.get(id)? == &ir) == (sent.get(id)? == &ir)));
            places.retain(|id, _| has_it(id) != Some(true));
        }
    }
    next.let_go(day);
}

/// A day's new lineup, as staging on its board. One an earlier day's edit carries into is held, so the
/// edit doesn't come back over it; left as that edit has it, it has nothing of its own and follows it.
fn set_day(desk: &Desk, choices: &mut Choices, day: usize, staged: &Staged) {
    let places = choices.before_ir.remove(&day);
    choices.let_go(day);
    let Some(board) = desk.board(day) else { return };
    let whole = whole_lineup(board, staged);
    if desk.before(day) == Some(&whole) {
        return;
    }
    if desk.choices.held.contains(&day) || desk.carried_into(day) {
        choices.held.insert(day);
        choices.staged.insert(day, whole);
        choices.before_ir.extend(places.map(|places| (day, places)));
    } else {
        choices.staged.insert(day, normalize(board, staged));
    }
}

/// A player's staged moves taken back from the day a drop made now takes him, swaps and all.
fn take_back(desk: &Desk, choices: &mut Choices, player: i64) {
    choices.staged = unstage_from(&desk.boards, &choices.staged, player, desk.drops_from.unwrap_or(0));
}

/// The add in the tray let go, giving back the drop it took over, and the next one kept, taking over a
/// staged drop of the player it replaces.
fn pick_up(desk: &Desk, choices: &mut Choices, pick: Option<AddPick>) {
    if let Some(back) = choices.add.and_then(|a| a.took).filter(|id| !choices.drops.contains(id)) {
        choices.drops.push(back);
        take_back(desk, choices, back);
    }
    choices.add = pick.map(|p| {
        let took = p.drop.filter(|id| choices.drops.contains(id));
        choices.drops.retain(|&id| Some(id) != took);
        AddPick { took, bench: p.bench && p.from.is_some(), ..p }
    });
}
