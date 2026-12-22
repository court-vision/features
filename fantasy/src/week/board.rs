//! ESPN's lineup for a day: its slot ids, and where every player sits once staged moves are
//! applied. Ported from the Week desk's `lib/lineup-editor.ts` (the pieces the week needs); the
//! lineup rules (who may sit where, a move's result) build on these.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub use super::facts::{LineupPlayer, LineupSlotDef, LineupState};

pub const UTIL_SLOT_ID: i64 = 11;
pub const BENCH_SLOT_ID: i64 = 12;
pub const IR_SLOT_ID: i64 = 13;

/// Render order; also every slot the editor may touch (ESPN's 14 and 15 never are).
pub const SLOT_ORDER: [i64; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];

/// ESPN's slot names by id.
pub fn slot_name(id: i64) -> String {
    let name = match id {
        0 => "PG",
        1 => "SG",
        2 => "SF",
        3 => "PF",
        4 => "C",
        5 => "G",
        6 => "F",
        7 => "SG/SF",
        8 => "G/F",
        9 => "PF/C",
        10 => "F/C",
        11 => "UT",
        12 => "BE",
        13 => "IR",
        _ => return format!("Slot {id}"),
    };
    name.to_string()
}

/// A slot that scores: PG through UT.
pub fn is_active_slot(id: i64) -> bool {
    (0..=11).contains(&id)
}

/// Player id -> slot id, only for players whose slot differs from the board.
pub type Staged = BTreeMap<i64, i64>;

/// Where every player sits once the staged moves are applied (player id -> slot id).
pub fn assignment(state: &LineupState, staged: &Staged) -> HashMap<i64, i64> {
    state.players.iter().map(|p| (p.player_id, slot_of(p, staged))).collect()
}

/// Where one player sits once the staged moves are applied.
pub fn slot_of(p: &LineupPlayer, staged: &Staged) -> i64 {
    staged.get(&p.player_id).copied().unwrap_or(p.lineup_slot_id)
}

/// The staged moves that still differ from the board (and name a player on it).
pub fn normalize(state: &LineupState, staged: &Staged) -> Staged {
    let by_id: HashMap<i64, &LineupPlayer> = state.players.iter().map(|p| (p.player_id, p)).collect();
    staged
        .iter()
        .filter(|(id, slot)| by_id.get(id).is_some_and(|p| p.lineup_slot_id != **slot))
        .map(|(id, slot)| (*id, *slot))
        .collect()
}

/// One row per slot instance (`UT` has three, told apart by `ordinal`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotRow {
    pub slot_id: i64,
    pub slot: String,
    pub ordinal: usize,
    /// The player's id, or None for an open spot.
    pub player: Option<i64>,
}

/// One row per slot instance, in the board's slot order. A player keeps the ordinal he held on
/// the board; a player staged into the slot takes the first vacated one; open ordinals sink to the
/// bottom of their slot. A player whose slot has no definition (ESPN's 14/15) still gets a row.
pub fn slot_rows(state: &LineupState, staged: &Staged) -> Vec<SlotRow> {
    let assign = assignment(state, staged);
    let mut placed: HashSet<i64> = HashSet::new();
    let mut rows = Vec::new();
    for def in &state.slots {
        let count = def.count.max(0) as usize;
        let mut cells: Vec<Option<i64>> = vec![None; count];
        let on_board = state.players.iter().filter(|p| p.lineup_slot_id == def.slot_id);
        for (i, p) in on_board.enumerate() {
            if assign.get(&p.player_id) == Some(&def.slot_id) && i < count {
                cells[i] = Some(p.player_id);
                placed.insert(p.player_id);
            }
        }
        for p in &state.players {
            if placed.contains(&p.player_id) || assign.get(&p.player_id) != Some(&def.slot_id) {
                continue;
            }
            match cells.iter().position(Option::is_none) {
                Some(empty) => cells[empty] = Some(p.player_id),
                // Over capacity: validation reports it, the row still shows.
                None => cells.push(Some(p.player_id)),
            }
            placed.insert(p.player_id);
        }
        let filled = cells.iter().enumerate().filter(|(_, c)| c.is_some());
        let open = cells.iter().enumerate().filter(|(_, c)| c.is_none());
        for (ordinal, player) in filled.chain(open) {
            rows.push(SlotRow { slot_id: def.slot_id, slot: def.slot.clone(), ordinal, player: *player });
        }
    }
    let mut stray = 0;
    for p in &state.players {
        if placed.contains(&p.player_id) {
            continue;
        }
        let slot = assign.get(&p.player_id).copied().unwrap_or(p.lineup_slot_id);
        rows.push(SlotRow { slot_id: slot, slot: slot_name(slot), ordinal: stray, player: Some(p.player_id) });
        stray += 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(id: i64, slot: i64) -> LineupPlayer {
        LineupPlayer { player_id: id, lineup_slot_id: slot, ..Default::default() }
    }

    fn board() -> LineupState {
        LineupState {
            slots: vec![
                LineupSlotDef { slot_id: 0, slot: "PG".into(), count: 1 },
                LineupSlotDef { slot_id: 11, slot: "UT".into(), count: 2 },
                LineupSlotDef { slot_id: 12, slot: "BE".into(), count: 2 },
            ],
            players: vec![player(1, 0), player(2, 11), player(3, 11), player(4, 12), player(5, 14)],
            ..Default::default()
        }
    }

    #[test]
    fn a_staged_player_takes_the_spot_he_frees() {
        let staged: Staged = [(2, 12), (4, 11)].into_iter().collect();
        let rows = slot_rows(&board(), &staged);
        let ut: Vec<_> = rows.iter().filter(|r| r.slot_id == 11).map(|r| (r.ordinal, r.player)).collect();
        assert_eq!(ut, vec![(0, Some(4)), (1, Some(3))]);
        let be: Vec<_> = rows.iter().filter(|r| r.slot_id == 12).map(|r| (r.ordinal, r.player)).collect();
        assert_eq!(be, vec![(0, Some(2)), (1, None)]);
        // ESPN's slot 14 has no definition and still shows.
        assert_eq!(rows.last().map(|r| (r.slot.as_str(), r.player)), Some(("Slot 14", Some(5))));
    }

    #[test]
    fn normalize_keeps_only_real_moves() {
        let staged: Staged = [(1, 0), (2, 12), (99, 11)].into_iter().collect();
        assert_eq!(normalize(&board(), &staged), [(2, 12)].into_iter().collect());
    }
}
