//! What the last starter at each slot is worth, in a sport where no slot takes everybody.
//!
//! A basketball lineup is mostly spots anyone can fill, so one line divides its starters from the rest
//! (`draft::replacement_levels`). A baseball one is not: ten teams start ten catchers, and the eleventh is worth far less
//! than the eleventh first baseman, who can still be somebody's UTIL.
//!
//! The pool is seated in all the league's lineups at once, best first, each wherever a chain of moves makes room for him:
//! the players are then the most valuable set the league can start. The level of a slot is the best one left over who
//! could play there if a spot came free, himself or by moving others over. It is what the league loses with one of its
//! starters, so a player is worth his value over the lowest level among his slots.

use std::collections::BTreeMap;

/// A player as the league seats him.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct One {
    pub value: f64,
    /// The slots he can start in, a bit for each by its place in `Levels::slots`.
    pub slots: u64,
    /// Nobody has drafted him.
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Levels {
    /// The league's starting slots, each once, in the order sent.
    pub slots: Vec<String>,
    /// The level of each; 0 where nobody is left over.
    at: Vec<f64>,
}

/// The league's starting slots and how many of each there are over all its teams. The first 64 names count: no sport has
/// as many.
pub fn seats(starting: &[String], teams: i64) -> Vec<(String, usize)> {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut names: Vec<&str> = Vec::new();
    for slot in starting {
        if !count.contains_key(slot.as_str()) && names.len() < 64 {
            names.push(slot);
        }
        *count.entry(slot).or_default() += teams.max(0) as usize;
    }
    names.into_iter().map(|name| (name.to_string(), count[name])).collect()
}

/// The bits of `One::slots` for the slots `his` holds for.
pub fn bits(slots: &[String], his: impl Fn(&str) -> bool) -> u64 {
    slots.iter().enumerate().filter(|(_, slot)| his(slot)).fold(0, |bits, (i, _)| bits | 1 << i)
}

/// Who holds the seats of each slot, by his slots.
struct Seated {
    room: Vec<usize>,
    holders: Vec<Vec<u64>>,
}

impl Seated {
    /// Seat him, moving others over where that makes room.
    fn seat(&mut self, his: u64, tried: &mut u64) -> bool {
        for i in (0..self.room.len()).filter(|i| his >> i & 1 == 1) {
            if *tried >> i & 1 == 1 {
                continue;
            }
            *tried |= 1 << i;
            if self.holders[i].len() < self.room[i] {
                self.holders[i].push(his);
                return true;
            }
            for k in 0..self.holders[i].len() {
                let holder = self.holders[i][k];
                if self.seat(holder, tried) {
                    self.holders[i][k] = his;
                    return true;
                }
            }
        }
        false
    }

    /// The slots a player can play in for one to come free at slot `i`.
    fn reaches(&self, i: usize) -> u64 {
        let mut reach = 1u64 << i;
        loop {
            let more = (0..self.room.len()).filter(|k| self.holders[*k].iter().any(|his| his & reach != 0));
            let wider = more.fold(reach, |reach, k| reach | 1 << k);
            if wider == reach {
                return reach;
            }
            reach = wider;
        }
    }
}

impl Levels {
    /// `players` best first.
    pub fn of(seats: &[(String, usize)], players: &[One]) -> Levels {
        let mut seated =
            Seated { room: seats.iter().map(|(_, n)| *n).collect(), holders: vec![Vec::new(); seats.len()] };
        let mut left: Vec<&One> = Vec::new();
        // the slots from which nobody can be moved over any more: that never changes back
        let mut full = 0u64;
        for one in players {
            let mut tried = full;
            if one.slots & !full == 0 || !seated.seat(one.slots, &mut tried) {
                if one.slots & !full != 0 {
                    full = tried;
                }
                if one.open {
                    left.push(one);
                }
            }
        }
        let level = |i| {
            let reach = seated.reaches(i);
            left.iter().find(|one| one.slots & reach != 0).map_or(0.0, |one| one.value)
        };
        Levels {
            slots: seats.iter().map(|(name, _)| name.clone()).collect(),
            at: (0..seats.len()).map(level).collect(),
        }
    }

    /// The highest of them.
    pub fn highest(&self) -> f64 {
        self.at.iter().copied().reduce(f64::max).unwrap_or(0.0)
    }

    /// The lowest level among his slots, and the slot, when it is a scarce one: another that the same kind of player
    /// fills has a higher level. None for one who starts nowhere.
    pub fn of_his(&self, slots: u64, same_kind: impl Fn(&str) -> bool) -> Option<(f64, Option<&str>)> {
        let his = (0..self.at.len()).filter(|i| slots >> i & 1 == 1);
        let lowest = his.min_by(|a, b| self.at[*a].total_cmp(&self.at[*b]))?;
        let level = self.at[lowest];
        let scarce = (0..self.at.len()).any(|i| self.at[i] > level && same_kind(&self.slots[i]));
        Some((level, scarce.then(|| self.slots[lowest].as_str())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u64 = 1;
    const FIRST: u64 = 2;
    const UTIL: u64 = 4;
    const P: u64 = 8;

    fn league(teams: i64) -> Vec<(String, usize)> {
        seats(&["C", "1B", "UTIL", "P", "P"].map(String::from), teams)
    }

    fn pool(of: &[(f64, u64)]) -> Vec<One> {
        of.iter().map(|&(value, slots)| One { value, slots, open: true }).collect()
    }

    #[test]
    fn a_slot_named_twice_has_twice_the_seats() {
        let named = |name: &str, n| (name.to_string(), n);
        assert_eq!(league(10), [named("C", 10), named("1B", 10), named("UTIL", 10), named("P", 20)]);
    }

    #[test]
    fn each_slot_has_the_level_of_who_could_take_it() {
        let players = pool(&[
            (90.0, FIRST | UTIL),
            (80.0, FIRST | UTIL),
            (70.0, FIRST | UTIL),
            (65.0, P),
            (60.0, P),
            (55.0, P),
            (50.0, C | UTIL),
            (20.0, C | UTIL),
        ]);
        let levels = Levels::of(&league(1), &players);
        let of = |slots| levels.of_his(slots, |slot| slot != "P").unwrap();
        // the third first baseman is the best left, and the second catcher the best of his own
        assert_eq!(of(FIRST | UTIL), (70.0, None));
        assert_eq!(of(C | UTIL), (20.0, Some("C")));
        assert_eq!(levels.of_his(P, |slot| slot == "P"), Some((55.0, None)));
        assert_eq!(levels.of_his(0, |_| true), None);
    }

    #[test]
    fn a_spot_is_freed_by_moving_others_over() {
        // the best one catches, and could play first
        let players = pool(&[(90.0, C | FIRST | UTIL), (80.0, FIRST | UTIL), (70.0, UTIL), (50.0, C), (20.0, FIRST)]);
        let levels = Levels::of(&league(1), &players);
        // without the first baseman he moves there, and the other catcher gets in
        assert_eq!(levels.of_his(FIRST, |_| true), Some((50.0, None)));
        // nobody who plays at first can catch
        assert_eq!(levels.of_his(C, |_| true), Some((50.0, None)));
        assert_eq!(levels.of_his(P, |_| true), Some((0.0, Some("P"))));
    }

    #[test]
    fn one_who_is_drafted_keeps_his_seat_and_is_nobodys_replacement() {
        let mut players = pool(&[(90.0, C), (40.0, C), (30.0, C)]);
        players[1].open = false;
        assert_eq!(Levels::of(&league(1), &players).of_his(C, |_| true), Some((30.0, None)));
        // nobody left: nothing to be better than
        assert_eq!(Levels::of(&league(3), &players).of_his(C, |_| true), Some((0.0, None)));
    }

    #[test]
    fn no_set_the_league_can_start_is_worth_more() {
        // every subset of small random pools against the seats, by brute force
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        for _ in 0..200 {
            let league = league(1);
            let mut players: Vec<One> = (0..8)
                .map(|_| One { value: next(100) as f64 + next(100) as f64 / 128.0, slots: 1 + next(15), open: true })
                .collect();
            players.sort_by(|a, b| b.value.total_cmp(&a.value));
            let best = |league: &[(String, usize)], without: usize| {
                let mut best = 0.0f64;
                for set in 0u32..1 << players.len() {
                    if set >> without & 1 == 1 && without < players.len() {
                        continue;
                    }
                    let its: Vec<&One> =
                        players.iter().enumerate().filter(|(i, _)| set >> i & 1 == 1).map(|(_, one)| one).collect();
                    let room = league.iter().map(|(_, n)| *n).collect();
                    let mut seated = Seated { room, holders: vec![Vec::new(); league.len()] };
                    if its.iter().all(|one| seated.seat(one.slots, &mut 0)) {
                        best = best.max(its.iter().map(|one| one.value).sum());
                    }
                }
                best
            };
            let levels = Levels::of(&league, &players);
            let all = best(&league, 99);
            for (i, one) in players.iter().enumerate() {
                let (level, _) = levels.of_his(one.slots, |_| true).unwrap();
                let over = one.value - level;
                let lost = all - best(&league, i);
                // what the league loses without him: nothing for one it doesn't start
                assert!((lost - over.max(0.0)).abs() < 1e-9, "{one:?}: lost {lost}, over {over}");
            }
        }
    }
}
