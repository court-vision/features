//! The lineup's rules: which slots a player may move to, who swaps with him, the moves that go to
//! ESPN and why a lineup can't be sent.
//!
//! A port of the frontend's `lib/lineup-editor.ts`, which worked these out in the browser on every
//! click ("Move browser processing to the server", step 1). A lineup change is a [`Staged`]: the
//! players whose slot differs from the board ESPN holds, so everything here reads one board and one
//! staging and nothing else.
//!
//! ESPN's rules, as they have been met:
//!
//! - The bench takes anyone and has no limit of its own: its slot count only sizes the roster, so a
//!   starter can always sit, leaving his spot empty.
//! - ESPN lists IR for every player and refuses it when the move lands unless he is injured
//!   (`TRAN_ROSTER_INELIGIBLE_IR_NOT_INJURED`). A suspension is not an injury.
//! - Coming off IR takes a roster spot.
//! - Once a day's games have started, a move to or from IR counts from the next day. So a player's own game
//!   doesn't hold him back from IR, nor on it ([`locked_out`]; seen on 2026-12-31). A later day's lineup takes no
//!   such move (`Desk::ir_waits`).
//! - ESPN's own slots (basketball's 14 and 15) are never edited.
//!
//! The backend checks every send again before it asks ESPN (`services/lineup_planner.py`,
//! `validate_moves`); the codes and the sentences here are that check's.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::week::board::{normalize, slot_of, LineupPlayer, LineupState, Staged};

/// The injury words ESPN's own IR rule takes, as cv-core spells them (`IR_STATUSES`).
const IR_STATUSES: [&str; 5] = ["OUT", "O", "IL", "IL+", "INJURY_RESERVE"];

/// One slot change: from the slot ESPN's board shows to the one asked for.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "LineupMove")]
pub struct Move {
    pub player_id: i64,
    pub from_slot_id: i64,
    pub to_slot_id: i64,
}

impl Move {
    /// What it does on a board of this sport.
    pub fn role(&self, sport: Sport) -> Role {
        let slots = sport.slots();
        if self.from_slot_id == slots.bench() && slots.is_active(self.to_slot_id) {
            Role::Start
        } else if self.to_slot_id == slots.bench() {
            Role::Bench
        } else {
            Role::Shift
        }
    }

    /// Whether it puts him on IR or takes him off it.
    pub fn is_of_ir(&self, sport: Sport) -> bool {
        let ir = sport.slots().ir();
        (self.from_slot_id == ir) != (self.to_slot_id == ir)
    }
}

/// What a move does: bench to a starting slot, anything to the bench, or the rest (one starting slot
/// to another, and IR). In the order moves are sent.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, JsonSchema)]
#[schemars(rename = "LineupMoveRole")]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Start,
    Shift,
    Bench,
}

/// One reason a lineup can't be sent, as the backend's own check gives it. No player: a whole slot's.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MoveError {
    pub player_id: Option<i64>,
    pub code: &'static str,
    pub message: String,
}

/// How many of a slot the league has.
fn slot_count(board: &LineupState, slot: i64) -> i64 {
    let named = || board.slots.iter().find(|s| s.slot_id == slot).map_or(0, |s| s.count);
    board.slot_counts.get(&slot.to_string()).copied().unwrap_or_else(named).max(0)
}

/// The roster's spots off IR: every slot the league has except IR. ESPN's roster limit is this many
/// players off IR.
pub fn roster_spots(board: &LineupState) -> i64 {
    let counted = board.slot_counts.keys().filter_map(|k| k.parse::<i64>().ok());
    let ids: BTreeSet<i64> = counted.chain(board.slots.iter().map(|s| s.slot_id)).collect();
    let ir = board.sport.slots().ir();
    ids.into_iter().filter(|&id| id != ir).map(|id| slot_count(board, id)).sum()
}

/// How many players a slot can hold: its count, or the whole roster for the bench.
pub fn slot_capacity(board: &LineupState, slot: i64) -> i64 {
    if slot == board.sport.slots().bench() {
        roster_spots(board)
    } else {
        slot_count(board, slot)
    }
}

/// ESPN's `injured` flag, or an injury status: what its IR rule checks.
pub fn is_injured(p: &LineupPlayer) -> bool {
    let status = p.injury_status.as_deref().unwrap_or("").to_uppercase();
    p.injured || IR_STATUSES.contains(&status.as_str())
}

/// Whether ESPN lets him sit in a slot at all, whoever else is in it.
pub fn can_occupy(board: &LineupState, p: &LineupPlayer, slot: i64) -> bool {
    let slots = board.sport.slots();
    slot == slots.bench() || (p.eligible_slot_ids.contains(&slot) && (slot != slots.ir() || is_injured(p)))
}

fn player(board: &LineupState, id: i64) -> Option<&LineupPlayer> {
    board.players.iter().find(|p| p.player_id == id)
}

/// Whether ESPN's lock keeps him from ending up in a slot. A game that has begun keeps him out of every
/// one but IR, and the bench when he comes off IR: that move is the next day's. In a sport whose lineup
/// covers more than a day nobody has seen it, so there the lock holds.
pub fn locked_out(board: &LineupState, p: &LineupPlayer, slot: i64) -> bool {
    let slots = board.sport.slots();
    let next_day = slot == slots.ir() || (p.lineup_slot_id == slots.ir() && slot == slots.bench());
    p.locked && slot != p.lineup_slot_id && !(next_day && p.game_started && board.sport.days_per_period() == 1)
}

/// Who sits in a slot after the staging, in the board's order.
pub fn occupants<'a>(board: &'a LineupState, staged: &Staged, slot: i64) -> Vec<&'a LineupPlayer> {
    board.players.iter().filter(|p| slot_of(p, staged) == slot).collect()
}

/// The first holder of a slot who can take `slot_back` in exchange.
fn partner<'a>(
    board: &LineupState,
    holders: &[&'a LineupPlayer],
    mover: i64,
    slot_back: i64,
) -> Option<&'a LineupPlayer> {
    let can = |h: &LineupPlayer| !locked_out(board, h, slot_back) && can_occupy(board, h, slot_back);
    holders.iter().copied().find(|h| h.player_id != mover && can(h))
}

/// The slots a player may move to right now: one with a spare place, or a full one with a holder who
/// can swap into the player's own slot.
pub fn targets(board: &LineupState, staged: &Staged, id: i64) -> Vec<i64> {
    let Some(mover) = player(board, id) else { return Vec::new() };
    let current = slot_of(mover, staged);
    let slots = board.sport.slots();
    if !slots.touches(current) {
        return Vec::new();
    }
    let open = |&slot: &i64| {
        if slot == current || locked_out(board, mover, slot) || !can_occupy(board, mover, slot) {
            return false;
        }
        let capacity = slot_capacity(board, slot);
        let holders = occupants(board, staged, slot);
        capacity > 0 && ((holders.len() as i64) < capacity || partner(board, &holders, id, current).is_some())
    };
    slots.order().iter().copied().filter(open).collect()
}

/// Who swaps out when a player moves into a full slot. None when the slot has a spare place, or when
/// nobody in it can leave.
pub fn swap_partner<'a>(board: &'a LineupState, staged: &Staged, id: i64, target: i64) -> Option<&'a LineupPlayer> {
    let current = slot_of(player(board, id)?, staged);
    let holders = occupants(board, staged, target);
    if (holders.len() as i64) < slot_capacity(board, target) {
        return None;
    }
    partner(board, &holders, id, current)
}

/// The staging with a player moved into a slot: into a spare place when there is one, else swapped
/// with the first holder who can take his. The same staging when the move can't be made.
pub fn stage(board: &LineupState, staged: &Staged, id: i64, target: i64) -> Staged {
    let Some(mover) = player(board, id).filter(|p| !locked_out(board, p, target) && can_occupy(board, p, target))
    else {
        return staged.clone();
    };
    let current = slot_of(mover, staged);
    let capacity = slot_capacity(board, target);
    let slots = board.sport.slots();
    if target == current || !slots.touches(target) || !slots.touches(current) || capacity <= 0 {
        return staged.clone();
    }
    let mut next = staged.clone();
    next.insert(id, target);
    if occupants(board, staged, target).len() as i64 >= capacity {
        let Some(other) = swap_partner(board, staged, id, target) else { return staged.clone() };
        next.insert(other.player_id, current);
    }
    normalize(board, &next)
}

/// The staging with a player's move taken back, and the other half with it when it was a swap. When
/// others moved up behind him and his own slot is full without him, the moves that filled it come back
/// too, so an undo never leaves a slot over its limit.
pub fn unstage(board: &LineupState, staged: &Staged, id: i64) -> Staged {
    let mut next = unstage_leaving(board, staged, id);
    let (Some(&target), Some(mover)) = (staged.get(&id), player(board, id)) else { return next };
    let home = mover.lineup_slot_id;
    if is_over(board, &next, home) {
        // The round he was part of when there is one (each took the next one's slot), so the lineup is
        // whole again; else the fewest moves that make room.
        let back = moved_up(board, &next, home, |slot| slot == target)
            .or_else(|| moved_up(board, &next, home, |slot| has_room(board, &next, slot)));
        for other in back.unwrap_or_default() {
            next.remove(&other);
        }
    }
    next
}

/// The staging of a day a player is gone from: his move taken back, and the other half with it when it
/// was a swap. Whoever moved up into his slot stays there, since he leaves it.
pub fn unstage_leaving(board: &LineupState, staged: &Staged, id: i64) -> Staged {
    let mut next = staged.clone();
    let (Some(target), Some(mover)) = (next.remove(&id), player(board, id)) else { return next };
    let home = mover.lineup_slot_id;
    let swapped = board.players.iter().find(|p| p.lineup_slot_id == target && next.get(&p.player_id) == Some(&home));
    if let Some(other) = swapped {
        next.remove(&other.player_id);
    }
    next
}

fn is_over(board: &LineupState, staged: &Staged, slot: i64) -> bool {
    occupants(board, staged, slot).len() as i64 > slot_capacity(board, slot)
}

fn has_room(board: &LineupState, staged: &Staged, slot: i64) -> bool {
    (occupants(board, staged, slot).len() as i64) < slot_capacity(board, slot)
}

/// The shortest run of staged moves behind a slot: who moved into it, who moved into the slot he left,
/// and so on, up to one who left a slot that ends it.
fn moved_up(board: &LineupState, staged: &Staged, slot: i64, ends: impl Fn(i64) -> bool) -> Option<Vec<i64>> {
    let mut seen = BTreeSet::from([slot]);
    let mut runs = VecDeque::from([(slot, Vec::new())]);
    while let Some((into, run)) = runs.pop_front() {
        for p in board.players.iter().filter(|p| staged.get(&p.player_id) == Some(&into)) {
            let left = p.lineup_slot_id;
            let run: Vec<i64> = run.iter().copied().chain([p.player_id]).collect();
            if ends(left) {
                return Some(run);
            }
            if seen.insert(left) {
                runs.push_back((left, run));
            }
        }
    }
    None
}

/// The staging with each listed player put in his slot (a plan's moves, or one of today's moves). A
/// player listed twice lands on the later slot.
pub fn stage_moves(board: &LineupState, staged: &Staged, moves: &[(i64, i64)]) -> Staged {
    let mut next = staged.clone();
    next.extend(moves.iter().copied());
    normalize(board, &next)
}

/// The staging with each listed player's move taken back (`unstage`).
pub fn unstage_moves(board: &LineupState, staged: &Staged, ids: &[i64]) -> Staged {
    ids.iter().fold(staged.clone(), |s, &id| unstage(board, &s, id))
}

/// The moves to send: starts first, then shifts, then benchings, the two halves of a swap together.
pub fn moves(board: &LineupState, staged: &Staged) -> Vec<Move> {
    let mut left: Vec<Move> = board
        .players
        .iter()
        .map(|p| Move { player_id: p.player_id, from_slot_id: p.lineup_slot_id, to_slot_id: slot_of(p, staged) })
        .filter(|m| m.from_slot_id != m.to_slot_id)
        .collect();
    left.sort_by_key(|m| m.role(board.sport));
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let m = left.remove(0);
        out.push(m);
        let back = left.iter().position(|o| o.from_slot_id == m.to_slot_id && o.to_slot_id == m.from_slot_id);
        if let Some(back) = back {
            out.push(left.remove(back));
        }
    }
    out
}

fn ineligible(board: &LineupState, p: &LineupPlayer, slot: i64) -> String {
    let slots = board.sport.slots();
    if slot == slots.ir() {
        return format!("{} can't go on IR — ESPN only allows players it lists as injured (OUT) there", p.name);
    }
    let eligible: Vec<String> =
        p.eligible_slot_ids.iter().copied().filter(|&s| slots.is_active(s)).map(|s| slots.name(s)).collect();
    let at = if eligible.is_empty() { String::new() } else { format!(" (eligible: {})", eligible.join(", ")) };
    format!("{} isn't eligible at {}{at}", p.name, slots.name(slot))
}

fn move_error(board: &LineupState, p: &LineupPlayer, m: &Move) -> Option<MoveError> {
    let refused = |code, message| Some(MoveError { player_id: Some(p.player_id), code, message });
    let slots = board.sport.slots();
    if !slots.touches(m.from_slot_id) || !slots.touches(m.to_slot_id) {
        refused("UNTOUCHABLE_SLOT", "That slot cannot be edited".to_string())
    } else if locked_out(board, p, m.to_slot_id) {
        let why = if p.game_started { " (game started)" } else { "" };
        refused("LOCKED", format!("{} is locked{why}", p.name))
    } else if !can_occupy(board, p, m.to_slot_id) {
        refused("INELIGIBLE", ineligible(board, p, m.to_slot_id))
    } else {
        None
    }
}

/// Why a staging can't be sent; empty when it can. Each move is judged first, and only when all of
/// them stand on their own are the slots and the roster counted.
pub fn validate(board: &LineupState, staged: &Staged) -> Vec<MoveError> {
    let slots = board.sport.slots();
    let moves = moves(board, staged);
    let mut errors: Vec<MoveError> =
        moves.iter().filter_map(|m| player(board, m.player_id).and_then(|p| move_error(board, p, m))).collect();
    if !errors.is_empty() {
        return errors;
    }
    let mut held: BTreeMap<i64, i64> = BTreeMap::new();
    for p in &board.players {
        *held.entry(slot_of(p, staged)).or_default() += 1;
    }
    let landed: BTreeSet<i64> = moves.iter().map(|m| m.to_slot_id).filter(|&s| s != slots.bench()).collect();
    for slot in landed {
        let (n, limit) = (held[&slot], slot_capacity(board, slot));
        if n > limit {
            let message = format!("{} would hold {n} players (limit {limit})", slots.name(slot));
            errors.push(MoveError { player_id: None, code: "CAPACITY", message });
        }
    }
    // Coming off IR needs a roster spot; a board already over its limit isn't this send's doing.
    let before = board.players.iter().filter(|p| p.lineup_slot_id != slots.ir()).count() as i64;
    let after = board.players.iter().filter(|p| slot_of(p, staged) != slots.ir()).count() as i64;
    let spots = roster_spots(board);
    if after > before && after > spots {
        errors.push(MoveError {
            player_id: None,
            code: "ROSTER_FULL",
            message: format!(
                "Your roster is full: {after} players off IR for {spots} spots — drop someone or move a player to IR first"
            ),
        });
    }
    errors
}
