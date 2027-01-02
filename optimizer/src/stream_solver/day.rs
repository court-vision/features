//! One day's best lineup, kept as players come in one at a time.
//!
//! The same number as `lineup::best_lineup_value`, in whole units, but without starting over: the
//! solver asks what one more player is worth thousands of times on the same day. The sets of players
//! who can all start form a matroid, so the best lineup of a roster plus one player is the old lineup
//! with him in and at most one player out: the one worth the least of those he can push out, moving
//! others from seat to seat on the way.

use super::SLOTS;
use crate::stream_plan::MAX_SEATS;

/// The newcomer himself, where a seat's next holder is asked for.
const NEWCOMER: usize = usize::MAX;

/// A seat of one slot type, and who sits in it: his units (0: nobody) and the slots he may fill.
#[derive(Clone, Copy, Default)]
struct Seat {
    slot: u8,
    units: i64,
    slots: u16,
}

#[derive(Clone)]
pub(super) struct DayLineup {
    seats: [Seat; MAX_SEATS as usize],
    count: usize,
    /// What the starters score together.
    pub total: i64,
}

/// The slots of a set, lowest first.
pub(super) fn slots_of(mut set: u16) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let slot = set.trailing_zeros() as usize;
        set &= set.wrapping_sub(1);
        (slot < u16::BITS as usize).then_some(slot)
    })
}

impl DayLineup {
    /// Empty seats: `seats[slot]` of each slot type.
    pub fn new(seats: &[i64; SLOTS]) -> Self {
        let mut lineup = DayLineup { seats: [Seat::default(); MAX_SEATS as usize], count: 0, total: 0 };
        for (slot, &n) in seats.iter().enumerate() {
            for _ in 0..n {
                lineup.seats[lineup.count].slot = slot as u8;
                lineup.count += 1;
            }
        }
        lineup
    }

    fn filled(&self) -> &[Seat] {
        &self.seats[..self.count]
    }

    /// Seats a player worth `units` who may fill `slots`, when the lineup is better with him.
    pub fn add(&mut self, units: i64, slots: u16) {
        if units <= 0 || slots == 0 {
            return;
        }
        // Out from the newcomer: the slot types he may fill, then those the players in them may
        // fill, and so on. `mover[slot]` is the seat whose player would move into a seat of that type.
        let mut mover = [NEWCOMER; SLOTS];
        let (mut reached, mut fresh) = (slots, slots);
        let (mut out, mut least) = (None, units);
        while fresh != 0 && least > 0 {
            let mut next = 0u16;
            for (i, seat) in self.filled().iter().enumerate() {
                if fresh >> seat.slot & 1 == 0 {
                    continue;
                }
                if seat.units < least {
                    (out, least) = (Some(i), seat.units);
                }
                let further = seat.slots & !reached & !next;
                next |= further;
                slots_of(further).for_each(|slot| mover[slot] = i);
            }
            reached |= next;
            fresh = next;
        }
        // the seat given up, and back along the movers to the newcomer
        let Some(mut seat) = out else { return };
        self.total += units - least;
        loop {
            let from = mover[self.seats[seat].slot as usize];
            if from == NEWCOMER {
                (self.seats[seat].units, self.seats[seat].slots) = (units, slots);
                return;
            }
            (self.seats[seat].units, self.seats[seat].slots) = (self.seats[from].units, self.seats[from].slots);
            seat = from;
        }
    }

    /// The fewest units among the players in seats within reach of `slots`; `cap` when all have more.
    fn least_within(&self, slots: u16, cap: i64) -> i64 {
        let (mut reached, mut least) = (slots, cap);
        loop {
            let before = reached;
            for seat in self.filled() {
                if reached >> seat.slot & 1 == 1 {
                    least = least.min(seat.units);
                    reached |= seat.slots;
                }
            }
            if least == 0 || reached == before {
                return least;
            }
        }
    }

    /// What `add` would add to the total.
    pub fn gain(&self, units: i64, slots: u16) -> i64 {
        if units <= 0 || slots == 0 {
            return 0;
        }
        units - self.least_within(slots, units)
    }

    /// What the lineup would lose with one seat of this type fewer.
    pub fn seat_worth(&self, slot: usize) -> i64 {
        self.least_within(1 << slot, i64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lineup::{best_lineup_value, seat_list, DayPlayer};

    /// Random rosters on a usual lineup: the running lineup, and what `gain` said each player would
    /// add, against the lineup worked out from scratch.
    #[test]
    fn a_lineup_built_one_player_at_a_time_is_the_best_lineup() {
        let mut state = 88_172_645_463_325_252u64;
        let mut random = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        // PG, SG, SF, PF, C, G, F and three UT; the slots players of nine positions may fill
        let mut seats = [0i64; SLOTS];
        seats[..7].fill(1);
        seats[11] = 3;
        let slot_counts: Vec<(i64, i64)> = seats.iter().enumerate().map(|(s, &n)| (s as i64, n)).collect();
        let list = seat_list(&slot_counts);
        let kinds = [2081u16, 2082, 2083, 2116, 2120, 2124, 2064, 2136, 2150];
        for _ in 0..20_000 {
            let mut lineup = DayLineup::new(&seats);
            let mut roster: Vec<DayPlayer> = Vec::new();
            for id in 0..random(17) {
                let (units, slots) = (random(3000) as i64, kinds[random(9) as usize]);
                let gain = lineup.gain(units, slots);
                let before = lineup.total;
                lineup.add(units, slots);
                assert_eq!(lineup.total - before, gain);
                roster.push(DayPlayer { player_id: id as i64, value: units as f64, eligible: u64::from(slots) });
            }
            assert_eq!(best_lineup_value(&roster, &list), lineup.total as f64, "{roster:?}");
        }
    }

    #[test]
    fn a_seat_is_worth_the_player_the_lineup_would_lose() {
        // one PG seat and one UT; a guard in each
        let mut seats = [0i64; SLOTS];
        (seats[0], seats[11]) = (1, 1);
        let mut lineup = DayLineup::new(&seats);
        lineup.add(3000, 1 | 1 << 11);
        lineup.add(2000, 1 | 1 << 11);
        assert_eq!((lineup.seat_worth(0), lineup.seat_worth(11)), (2000, 2000));
        // a center who fits only the UT seat pushes the weaker guard out
        assert_eq!(lineup.gain(2500, 1 << 11), 500);
    }
}
