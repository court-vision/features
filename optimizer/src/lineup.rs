//! One day's lineup: the most a day's starters can score.
//!
//! A port of `services/stream_planner.py`'s `best_lineup_value` in the backend, step for step, so the
//! sums come out bit for bit the same: players are seated highest value first (ties by player id),
//! each through an augmenting path that keeps everyone already seated. With the value on players
//! alone this greedy is exact (the seated sets form a matroid).

/// Points closer than this are equal.
pub const EPS: f64 = 1e-9;

/// ESPN's active lineup slots: 0 to 11 (12 is the bench, 13 IR).
pub fn is_active(slot: i64) -> bool {
    (0..12).contains(&slot)
}

/// The slots a player may fill, as a bit set over ESPN slot ids 0 to 63. Only active slots (0 to 11)
/// are ever seated, so ids past 63 are never needed.
pub fn slot_mask(slots: &[i64]) -> u64 {
    slots.iter().filter(|&&s| (0..64).contains(&s)).fold(0u64, |m, &s| m | (1u64 << s))
}

/// A player in one day's lineup: his projected value if he plays that day (0 with no game, or out)
/// and the slots he may fill.
#[derive(Clone, Copy, Debug)]
pub struct DayPlayer {
    pub player_id: i64,
    pub value: f64,
    pub eligible: u64,
}

/// The lineup's seats: one per slot per count, active slots only, in slot id order.
pub fn seat_list(slot_counts: &[(i64, i64)]) -> Vec<i64> {
    let mut slots: Vec<(i64, i64)> = slot_counts.to_vec();
    slots.sort_by_key(|&(s, _)| s);
    let mut seats = Vec::new();
    for (slot, count) in slots {
        if is_active(slot) {
            for _ in 0..count.max(0) {
                seats.push(slot);
            }
        }
    }
    seats
}

/// The most a day's starters can score, seats as `seat_list` gives them.
pub fn best_lineup_value(players: &[DayPlayer], seats: &[i64]) -> f64 {
    let mut order: Vec<usize> = (0..players.len()).collect();
    order.sort_by(|&a, &b| {
        let (pa, pb) = (&players[a], &players[b]);
        (-pa.value).partial_cmp(&-pb.value).unwrap_or(std::cmp::Ordering::Equal).then(pa.player_id.cmp(&pb.player_id))
    });
    let mut owner: Vec<Option<usize>> = vec![None; seats.len()];
    let mut seen = vec![false; seats.len()];
    let mut total = 0.0;
    for i in order {
        if players[i].value > EPS {
            seen.iter_mut().for_each(|s| *s = false);
            if seat(i, players, seats, &mut owner, &mut seen) {
                total += players[i].value;
            }
        }
    }
    total
}

fn seat(i: usize, players: &[DayPlayer], seats: &[i64], owner: &mut [Option<usize>], seen: &mut [bool]) -> bool {
    for j in 0..seats.len() {
        if seen[j] || players[i].eligible & (1u64 << seats[j]) == 0 {
            continue;
        }
        seen[j] = true;
        let holder = owner[j];
        if holder.is_none() || seat(holder.unwrap(), players, seats, owner, seen) {
            owner[j] = Some(i);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: i64, value: f64, slots: &[i64]) -> DayPlayer {
        DayPlayer { player_id: id, value, eligible: slot_mask(slots) }
    }

    #[test]
    fn seats_the_best_players_through_augmenting_paths() {
        // PG, SG and a UT seat; the guard who can only play PG is moved aside by re-seating
        let seats = seat_list(&[(11, 1), (0, 1), (1, 1), (12, 3)]);
        assert_eq!(seats, vec![0, 1, 11]);
        let players = [p(1, 30.0, &[0, 11]), p(2, 25.0, &[0]), p(3, 20.0, &[1, 11]), p(4, 10.0, &[11])];
        assert_eq!(best_lineup_value(&players, &seats), 75.0);
    }

    #[test]
    fn a_player_worth_nothing_never_starts() {
        let seats = seat_list(&[(11, 2)]);
        assert_eq!(best_lineup_value(&[p(1, 0.0, &[11]), p(2, 1e-12, &[11])], &seats), 0.0);
    }
}
