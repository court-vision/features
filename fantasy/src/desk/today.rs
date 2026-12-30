//! Today's moves staged onto today's lineup: the rows the backend's daily actions suggest (start him,
//! send him to IR), which of them are staged, and what a press on one does. A port of the staging half
//! of the frontend's `lib/daily-actions.ts`.
//!
//! One player can be named by two rows: a start benches a hurt starter and an IR row sends him to IR. A
//! press on either never undoes the other.

use std::collections::HashSet;

use schemars::JsonSchema;
use serde::Deserialize;

use super::choices::AddPick;
use crate::lineup_rules::{stage_moves, unstage_moves, validate, MoveError};
use crate::week::board::{LineupState, Staged};

/// One of today's moves as the backend gives it (`DailyAction`), the fields staging reads.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, JsonSchema)]
#[schemars(rename = "TodayRow")]
#[serde(default)]
pub struct Row {
    pub id: String,
    /// "scratch", "start", "ir_in", "ir_out", "add" or "add_drop".
    pub kind: String,
    /// The lineup moves it stages, its subject's first.
    pub moves: Vec<RowMove>,
    /// The pickup an "add" or "add_drop" stages instead.
    pub transaction: Option<RowAdd>,
    pub blocked_reason: Option<String>,
}

/// Who is picked up, and who is dropped for him.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "TodayRowAdd")]
#[serde(default)]
pub struct RowAdd {
    pub pickup: RowPlayer,
    pub drop_player_id: Option<i64>,
}

/// The player picked up.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "TodayRowPlayer")]
#[serde(default)]
pub struct RowPlayer {
    pub player_id: i64,
}

/// A player and the slot he goes to.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "TodayRowMove")]
#[serde(default)]
pub struct RowMove {
    pub player_id: i64,
    pub to_slot_id: i64,
}

impl Row {
    /// Whether it stages lineup moves, and can.
    pub fn stages(&self) -> bool {
        matches!(self.kind.as_str(), "start" | "scratch" | "ir_in" | "ir_out")
            && !self.moves.is_empty()
            && !self.blocked()
    }

    /// The add it stages into the tray, made now; none for lineup moves, or one that can't be made.
    pub fn add(&self) -> Option<AddPick> {
        let add = self.transaction.filter(|_| matches!(self.kind.as_str(), "add" | "add_drop") && !self.blocked())?;
        Some(AddPick { player: add.pickup.player_id, drop: add.drop_player_id, ..AddPick::default() })
    }

    fn blocked(&self) -> bool {
        self.blocked_reason.as_deref().is_some_and(|r| !r.is_empty())
    }

    /// The order rows are staged together: starts first, then IR, whose move for a player both name wins.
    fn order(&self) -> u8 {
        match self.kind.as_str() {
            "start" | "scratch" => 0,
            "ir_in" => 1,
            _ => 2,
        }
    }

    fn subject_staged(&self, staged: &Staged) -> bool {
        self.moves.first().is_some_and(|m| landed(m, staged))
    }

    /// Whether its subject sits where it puts him. A scratch is there to take a ruled-out starter out, so
    /// everyone else it moves has to have landed too, or sit on IR.
    pub fn is_staged(&self, board: &LineupState, staged: &Staged) -> bool {
        let gone = |m: &RowMove| landed(m, staged) || to_ir(board, m, staged);
        self.stages() && self.subject_staged(staged) && (self.kind != "scratch" || self.moves[1..].iter().all(gone))
    }
}

fn landed(m: &RowMove, staged: &Staged) -> bool {
    staged.get(&m.player_id) == Some(&m.to_slot_id)
}

/// Whether the player it moves is staged on IR.
fn to_ir(board: &LineupState, m: &RowMove, staged: &Staged) -> bool {
    staged.get(&m.player_id) == Some(&board.sport.slots().ir())
}

fn pairs<'a>(moves: impl Iterator<Item = &'a RowMove>) -> Vec<(i64, i64)> {
    moves.map(|m| (m.player_id, m.to_slot_id)).collect()
}

/// The staging with a row's moves on it. Its subject always lands; another player it moves stays put when
/// he is staged on IR, out of the slot either way.
pub fn stage_row(board: &LineupState, staged: &Staged, row: &Row) -> Staged {
    let moved = row.moves.iter().enumerate();
    let moved = moved.filter(|(i, m)| *i == 0 || !to_ir(board, m, staged)).map(|(_, m)| m);
    stage_moves(board, staged, &pairs(moved))
}

/// The staging with a row taken back: only the players still where it put them, then whoever that took off
/// another staged row goes back where that row puts him, while there is room for him.
pub fn unstage_row(board: &LineupState, staged: &Staged, row: &Row, rows: &[Row]) -> Staged {
    let mine: Vec<i64> = row.moves.iter().filter(|m| landed(m, staged)).map(|m| m.player_id).collect();
    let mut next = unstage_moves(board, staged, &mine);
    let still = |r: &&Row| r.moves.first().is_some_and(|m| landed(m, staged) && !mine.contains(&m.player_id));
    let mut others: Vec<&Row> = rows.iter().filter(|r| r.id != row.id && r.stages()).filter(still).collect();
    others.sort_by_key(|r| r.order());
    for r in others {
        let lost = |m: &&RowMove| staged.contains_key(&m.player_id) && !next.contains_key(&m.player_id);
        let back = pairs(r.moves.iter().filter(lost));
        let tried = stage_moves(board, &next, &back);
        if r.subject_staged(&next) || problems(board, &tried).is_subset(&problems(board, &next)) {
            next = tried;
        }
    }
    next
}

/// What a staging breaks, each problem as one that can be compared.
fn problems(board: &LineupState, staged: &Staged) -> HashSet<(Option<i64>, &'static str, String)> {
    let found = validate(board, staged).into_iter();
    found.map(|MoveError { player_id, code, message }| (player_id, code, message)).collect()
}

/// The rows that can be staged together on what is staged now, and the staging they make. The backend
/// judges each row against the board alone, so two can claim one open slot: a row that would add a problem
/// is left out.
pub fn stage_all<'a>(board: &LineupState, staged: &Staged, rows: &'a [Row]) -> (Staged, Vec<&'a Row>) {
    let mut left: Vec<&Row> = rows.iter().filter(|r| r.stages() && !r.is_staged(board, staged)).collect();
    left.sort_by_key(|r| r.order());
    let mut next = staged.clone();
    let mut known = problems(board, &next);
    let mut taken = Vec::new();
    for row in left {
        let tried = stage_row(board, &next, row);
        let found = problems(board, &tried);
        if found.is_subset(&known) {
            (next, known) = (tried, found);
            taken.push(row);
        }
    }
    (next, taken)
}
