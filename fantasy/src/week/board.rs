//! One day's ESPN lineup as the backend reads it (its `LineupState`), ESPN's slot ids, and a change
//! to that lineup before it is sent.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// ESPN's bench and IR slots.
pub const BENCH: i64 = 12;
pub const IR: i64 = 13;

/// Every slot a lineup may use, in the order it is shown. ESPN's 14 and 15 are never edited.
pub const SLOT_ORDER: [i64; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, BENCH, IR];

const SLOT_NAMES: [&str; 14] = ["PG", "SG", "SF", "PF", "C", "G", "F", "SG/SF", "G/F", "PF/C", "F/C", "UT", "BE", "IR"];

/// "PG", or "Slot 14" for one ESPN doesn't name.
pub fn slot_name(slot: i64) -> String {
    let named = usize::try_from(slot).ok().and_then(|i| SLOT_NAMES.get(i));
    named.map_or_else(|| format!("Slot {slot}"), ToString::to_string)
}

/// A slot whose player scores.
pub fn is_active(slot: i64) -> bool {
    (0..BENCH).contains(&slot)
}

/// One player on the board. `player_id` is ESPN's.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct BoardPlayer {
    pub player_id: i64,
    pub name: String,
    pub lineup_slot_id: i64,
    #[serde(default)]
    pub eligible_slot_ids: Vec<i64>,
    /// ESPN's own flag, which its IR rule reads.
    #[serde(default)]
    pub injured: bool,
    #[serde(default)]
    pub injury_status: Option<String>,
    #[serde(default)]
    pub game_started: bool,
    /// He can't be moved: his game has started, or ESPN locked him.
    #[serde(default)]
    pub locked: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct SlotDef {
    pub slot_id: i64,
    pub slot: String,
    pub count: i64,
}

/// A day's lineup as ESPN holds it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Board {
    #[serde(default)]
    pub nba_date: Option<NaiveDate>,
    /// "19:00": the first tip on the whole slate that day, Eastern.
    #[serde(default)]
    pub first_game_time_et: Option<String>,
    #[serde(default)]
    pub players: Vec<BoardPlayer>,
    #[serde(default)]
    pub slots: Vec<SlotDef>,
    /// How many of each slot the league has, by slot id.
    #[serde(default)]
    pub slot_counts: BTreeMap<String, i64>,
    #[serde(default)]
    pub can_write: bool,
    #[serde(default)]
    pub write_blocked_reason: Option<String>,
}

/// A lineup change not sent yet: each player moved, and his new slot. Only players whose slot differs
/// from the board's are in it.
pub type Staged = BTreeMap<i64, i64>;

/// Where a player sits once the change is made.
pub fn slot_of(p: &BoardPlayer, staged: &Staged) -> i64 {
    staged.get(&p.player_id).copied().unwrap_or(p.lineup_slot_id)
}

/// The change without the players it leaves where they are, or who have left the board.
pub fn normalize(board: &Board, staged: &Staged) -> Staged {
    let moved = |p: &BoardPlayer| (p.player_id, slot_of(p, staged));
    let differs = |p: &&BoardPlayer| slot_of(p, staged) != p.lineup_slot_id;
    board.players.iter().filter(differs).map(moved).collect()
}
