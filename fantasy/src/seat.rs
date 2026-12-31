//! A roster's day: the players whose team plays, seated in the league's lineup slots best first,
//! each worth his value times his chance to play (the backend's `league_projection._seat` and
//! `draft_congestion.lineup`).
//!
//! The seating is the greedy with augmenting paths the draft board trusts: each player, best first
//! (ties by order), is seated if some chain of re-seatings makes room for him, which never unseats
//! anyone. On the lineup matroid that is optimal, and the started set does not depend on the order
//! the slots are listed in.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use crate::price::Player;
use crate::week::plan::assign_min;

/// Slots that start nobody.
pub const NON_STARTING: [&str; 4] = ["BE", "IR", "Rookie", ""];

pub fn is_starting(slot: &str) -> bool {
    !NON_STARTING.contains(&slot)
}

/// The league's starting slots as instances: `{"UT": 3}` is three seats. Bench and IR hold no
/// starter; a count below 1 adds none.
pub fn active_slots(roster_slots: &BTreeMap<String, i64>) -> Vec<String> {
    let mut out = Vec::new();
    for (slot, &count) in roster_slots {
        let name = slot.trim();
        if !is_starting(name) {
            continue;
        }
        for _ in 0..count.max(0) {
            out.push(name.to_string());
        }
    }
    out
}

/// The value-maximizing lineup over `seats` for players given as (value, the slots each can
/// start in): who holds each seat, by index into `players`.
pub fn lineup(players: &[(f64, &BTreeSet<String>)], seats: &[String]) -> Vec<Option<usize>> {
    // each player's seats: the slot names he can fill, sorted, each name's seat indices in order
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (j, name) in seats.iter().enumerate() {
        by_name.entry(name.as_str()).or_default().push(j);
    }
    let fits: Vec<Vec<usize>> = players
        .iter()
        .map(|(_, slots)| {
            by_name.iter().filter(|(name, _)| slots.contains(**name)).flat_map(|(_, js)| js.iter().copied()).collect()
        })
        .collect();
    let mut owner: Vec<Option<usize>> = vec![None; seats.len()];
    let mut order: Vec<usize> = (0..players.len()).collect();
    order
        .sort_by(|&a, &b| players[b].0.partial_cmp(&players[a].0).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    for i in order {
        if !fits[i].is_empty() {
            let mut seen = vec![false; seats.len()];
            seat(i, &fits, &mut owner, &mut seen);
        }
    }
    owner
}

pub(crate) fn seat(i: usize, fits: &[Vec<usize>], owner: &mut [Option<usize>], seen: &mut [bool]) -> bool {
    for &j in &fits[i] {
        if seen[j] {
            continue;
        }
        seen[j] = true;
        let held = owner[j];
        if held.is_none() || seat(held.expect("checked"), fits, owner, seen) {
            owner[j] = Some(i);
            return true;
        }
    }
    false
}

/// Each player's points in the day's lineup, in `players` order (0 for one benched, idle or out),
/// and the day's total.
///
/// Nobody is seated who would cost the lineup points: the seat stays empty. A player with a day in two
/// kinds of slot (one who hits and pitches) is seated where the whole lineup gains the most (`best_seats`).
///
/// With `left` (today, read live: each NBA team whose game has started, with the share of it still
/// to play), a player whose game has started is locked where ESPN has him: in a starting slot he
/// holds it and adds the rest of his game, on the bench or IR he adds nothing. The players still to
/// play are seated in the slots the locked ones leave.
pub fn seat_day(
    players: &[&Player],
    day: NaiveDate,
    slots: &[String],
    left: Option<&BTreeMap<String, f64>>,
) -> (Vec<f64>, f64) {
    let mut out = vec![0.0; players.len()];
    let mut free: Vec<String> = slots.to_vec();
    let mut held = 0.0;
    let mut playing: Vec<(f64, &BTreeSet<String>)> = Vec::new();
    let mut index: Vec<usize> = Vec::new();
    // who could be seated as another kind too: his place in `playing`, and what he is there
    let mut turns: Vec<(usize, f64, &BTreeSet<String>)> = Vec::new();
    for (i, p) in players.iter().enumerate() {
        let share = left.zip(p.team.as_ref()).and_then(|(l, t)| l.get(t));
        if let Some(&share) = share {
            // his team's game has started: his slot is locked, whether he plays or not
            if p.slot.as_deref().is_some_and(|s| !is_starting(s)) {
                continue;
            }
            if let Some(s) = &p.slot {
                if let Some(k) = free.iter().position(|f| f == s) {
                    free.remove(k);
                }
            }
            out[i] = p.night_held(day).map_or(0.0, |n| n.expected()) * share.clamp(0.0, 1.0);
            held += out[i];
            continue;
        }
        let Some(by_kind) = p.nights.get(&day) else { continue };
        let Some((best, night)) = by_kind.best() else { continue };
        let ev = night.worth();
        if ev <= 0.0 {
            continue;
        }
        let others = by_kind.kinds().filter(|&(kind, night)| kind != best && night.worth() > 0.0);
        turns.extend(others.map(|(kind, night)| (playing.len(), night.worth(), p.slots_for(kind))));
        playing.push((ev, p.slots_for(best)));
        index.push(i);
    }
    if playing.is_empty() {
        return (out, held);
    }
    if slots.is_empty() {
        // no lineup known: everyone counts
        for (k, &i) in index.iter().enumerate() {
            out[i] = playing[k].0;
        }
        return (out, held + engine::pyfloat::sum(playing.iter().map(|p| p.0)));
    }
    let mut seated = Vec::new();
    if turns.is_empty() {
        for k in lineup(&playing, &free).into_iter().flatten() {
            out[index[k]] = playing[k].0;
            seated.push(playing[k].0);
        }
    } else {
        let row = |&(ev, his): &(f64, &BTreeSet<String>)| -> Vec<f64> {
            free.iter().map(|s| if his.contains(s) { ev } else { 0.0 }).collect()
        };
        let mut adds: Vec<Vec<f64>> = playing.iter().map(row).collect();
        for (k, ev, his) in turns {
            for (add, _) in adds[k].iter_mut().zip(&free).filter(|(_, s)| his.contains(*s)) {
                *add = ev;
            }
        }
        seated = best_seats(&adds);
        for (&i, &points) in index.iter().zip(&seated) {
            out[i] = points;
        }
    }
    (out, held + engine::pyfloat::sum(seated))
}

/// What each player adds in the best lineup when that depends on the seat he is in (he hits and pitches),
/// which `lineup` can't weigh. `adds[i][j]` is what player `i` adds in seat `j`, 0 where he can't start.
pub fn best_seats(adds: &[Vec<f64>]) -> Vec<f64> {
    // a place on the bench for each of them, which adds nothing
    let bench = std::iter::repeat_n(0.0, adds.len());
    let cost: Vec<Vec<f64>> = adds.iter().map(|row| row.iter().map(|x| -x).chain(bench.clone()).collect()).collect();
    assign_min(&cost).iter().zip(adds).map(|(&seat, row)| row.get(seat).copied().unwrap_or(0.0)).collect()
}

/// A roster's expected points on one day (`seat_day`'s total).
pub fn day_value(players: &[&Player], day: NaiveDate, slots: &[String], left: Option<&BTreeMap<String, f64>>) -> f64 {
    seat_day(players, day, slots, left).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_seats_is_the_greedys_lineup_where_a_value_is_the_same_in_every_seat() {
        let seats: Vec<String> = ["C", "OF", "OF", "UTIL", "UTIL"].map(String::from).to_vec();
        let names = ["C", "OF", "UTIL"];
        let mut n: u64 = 7;
        let mut next = |below: u64| {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (n >> 33) % below
        };
        for _ in 0..200 {
            let players: Vec<(f64, BTreeSet<String>)> = (0..9)
                .map(|_| {
                    (next(20) as f64 + 1.0, names.iter().filter(|_| next(2) == 0).map(|s| s.to_string()).collect())
                })
                .collect();
            let of: Vec<(f64, &BTreeSet<String>)> = players.iter().map(|(x, his)| (*x, his)).collect();
            let greedy: f64 = lineup(&of, &seats).into_iter().flatten().map(|k| players[k].0).sum();
            let row = |(x, his): &(f64, BTreeSet<String>)| -> Vec<f64> {
                seats.iter().map(|s| if his.contains(s) { *x } else { 0.0 }).collect()
            };
            let best = best_seats(&players.iter().map(row).collect::<Vec<_>>());
            assert_eq!(best.iter().sum::<f64>(), greedy, "{players:?}");
        }
    }
}
