//! ESPN's lineup for a day: where every player sits once staged moves are applied. Ported from the
//! Week desk's `lib/lineup-editor.ts` (the pieces the week needs); the lineup rules (who may sit
//! where, a move's result) build on these.
//!
//! What a slot id means is the sport's to say, so whatever reads one asks the board's
//! (`board.sport.slots()`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub use super::facts::{LineupPlayer, LineupSlotDef, LineupState};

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

/// The moves to and from IR of the days so far: who they have on IR or off it, and the slot he is in on a later
/// day with a lineup of its own. ESPN has one reach every day after it, those days too.
#[derive(Clone, Debug, Default)]
pub struct IrMoves(HashMap<i64, i64>);

impl IrMoves {
    /// Takes in a day: `was` is its lineup on ESPN, and `now` as the days after get it. Who comes off IR on a
    /// day still to come (`later`) does so the evening before and on his own, which leaves him on the bench. His
    /// seat is in that day's own lineup, and only a day without one of its own gets that.
    pub fn add(
        &mut self,
        board: &LineupState,
        later: bool,
        was: impl Fn(i64) -> Option<i64>,
        now: impl Fn(i64) -> Option<i64>,
    ) {
        // Seen with a lineup of one day only
        if board.sport.days_per_period() > 1 {
            return;
        }
        let slots = board.sport.slots();
        for id in board.players.iter().map(|p| p.player_id) {
            let (Some(was), Some(now)) = (was(id), now(id)) else { continue };
            let on_ir = now == slots.ir();
            if (was == slots.ir()) == on_ir {
                self.0.remove(&id);
            } else if self.0.get(&id).is_none_or(|slot| (*slot == slots.ir()) != on_ir) {
                self.0.insert(id, if later && !on_ir { slots.bench() } else { now });
            }
        }
    }

    /// What they change in a later day's lineup (player, slot). `lineup` is the day's without them, and `carried`
    /// the one the day before hands it, if it has none of its own. Who goes on IR is there from then on, and who
    /// comes off it is on the bench where his spot is taken. An IR move the day makes itself stands.
    pub fn lay(
        &self,
        board: &LineupState,
        lineup: impl Fn(i64) -> Option<i64>,
        carried: impl Fn(i64) -> Option<i64>,
    ) -> Vec<(i64, i64)> {
        let slots = board.sport.slots();
        let on_ir = |slot: i64| slot == slots.ir();
        let moved = |p: &LineupPlayer| {
            let (after, here) = (*self.0.get(&p.player_id)?, lineup(p.player_id)?);
            let after = carried(p.player_id).filter(|slot| on_ir(*slot) == on_ir(after)).unwrap_or(after);
            let own = on_ir(p.lineup_slot_id);
            (on_ir(after) != own && on_ir(here) == own).then_some((p.player_id, after))
        };
        let mut out: Vec<(i64, i64)> = board.players.iter().filter_map(moved).collect();
        let stays = |p: &&LineupPlayer| !out.iter().any(|(id, _)| *id == p.player_id);
        let mut taken: Vec<i64> = board.players.iter().filter(stays).filter_map(|p| lineup(p.player_id)).collect();
        for (_, slot) in out.iter_mut().filter(|(_, slot)| !on_ir(*slot)) {
            let room = board.slots.iter().filter(|s| s.slot_id == *slot).map(|s| s.count).sum::<i64>();
            if taken.iter().filter(|t| *t == slot).count() as i64 >= room {
                *slot = slots.bench();
            }
            taken.push(*slot);
        }
        out
    }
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
/// bottom of their slot. A player whose slot has no definition (one of ESPN's own) still gets a row.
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
        let name = state.sport.slots().name(slot);
        rows.push(SlotRow { slot_id: slot, slot: name, ordinal: stray, player: Some(p.player_id) });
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
