//! Planning one day's lineup: the best seating of the players who play, the league's active
//! slots, and the exact assignment that seats a previewed free agent. Ported from the Week desk's
//! `lib/week-grid.ts` (`planDay`, `activeSlots`, `recordedSlots`, `assignMin`).

use std::collections::{BTreeMap, HashMap};

use sport::Sport;

use super::board::LineupState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanSlot {
    pub slot_id: i64,
    pub count: i64,
}

#[derive(Clone, Debug)]
pub struct PlanCandidate {
    pub id: i64,
    pub avg: f64,
    pub eligible: Vec<i64>,
}

/// The best lineup for one day: candidate id -> active slot id. Greedy by projected points with an
/// augmenting path for each candidate, which is optimal here (the sets of players that can all be
/// seated form a matroid). Specific slots are tried before flexible ones, as the sport orders them.
pub fn plan_day(cands: &[PlanCandidate], slots: &[PlanSlot], sport: Sport) -> HashMap<i64, i64> {
    let order = sport.slots().order();
    let mut sorted_slots = slots.to_vec();
    sorted_slots.sort_by_key(|s| order.iter().position(|&id| id == s.slot_id));
    let instances: Vec<i64> =
        sorted_slots.iter().flat_map(|s| std::iter::repeat_n(s.slot_id, s.count.max(0) as usize)).collect();
    let mut sorted: Vec<&PlanCandidate> = cands.iter().collect();
    sorted.sort_by(|a, b| b.avg.partial_cmp(&a.avg).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
    let mut owner: Vec<Option<usize>> = vec![None; instances.len()];

    fn augment(
        ci: usize,
        seen: &mut Vec<bool>,
        sorted: &[&PlanCandidate],
        instances: &[i64],
        owner: &mut Vec<Option<usize>>,
    ) -> bool {
        for i in 0..instances.len() {
            if seen[i] || !sorted[ci].eligible.contains(&instances[i]) {
                continue;
            }
            seen[i] = true;
            let held = owner[i];
            if held.is_none_or(|h| augment(h, seen, sorted, instances, owner)) {
                owner[i] = Some(ci);
                return true;
            }
        }
        false
    }
    for ci in 0..sorted.len() {
        let mut seen = vec![false; instances.len()];
        augment(ci, &mut seen, &sorted, &instances, &mut owner);
    }
    owner.iter().enumerate().filter_map(|(i, ci)| ci.map(|ci| (sorted[ci].id, instances[i]))).collect()
}

/// The league's active slots (PG ... UT), or without a board `count` spots of the sport's usual lineup.
pub fn active_slots(state: Option<&LineupState>, sport: Sport, count: i64) -> Vec<PlanSlot> {
    let slots = sport.slots();
    match state {
        None => filled_up(BTreeMap::new(), sport, count),
        Some(s) => s
            .slots
            .iter()
            .filter(|d| slots.is_active(d.slot_id) && d.count > 0)
            .map(|d| PlanSlot { slot_id: d.slot_id, count: d.count })
            .collect(),
    }
}

/// The active spots finished days' records name (each as often as one day filled it), for when no
/// board says. A spot left empty on every day still exists, so the sport's usual lineup makes up any
/// shortfall.
pub fn recorded_slots(lineups: &[Option<&[(i64, i64)]>], sport: Sport, count: i64) -> Vec<PlanSlot> {
    let slots = sport.slots();
    let mut most: BTreeMap<i64, i64> = BTreeMap::new();
    for lineup in lineups.iter().flatten() {
        let mut held: BTreeMap<i64, i64> = BTreeMap::new();
        for (_, slot) in lineup.iter() {
            if slots.is_active(*slot) {
                *held.entry(*slot).or_insert(0) += 1;
            }
        }
        for (slot, n) in held {
            let e = most.entry(slot).or_insert(0);
            *e = (*e).max(n);
        }
    }
    if most.is_empty() {
        return Vec::new();
    }
    filled_up(most, sport, count)
}

/// A lineup (slot id -> spots) brought up to `count` spots: first with those of the sport's usual lineup
/// that it lacks, then with more of the sport's widest slot.
fn filled_up(mut lineup: BTreeMap<i64, i64>, sport: Sport, count: i64) -> Vec<PlanSlot> {
    let slots = sport.slots();
    let mut short = (count - lineup.values().sum::<i64>()).max(0);
    for (slot, usual) in sport.usual_lineup().into_iter().filter(|(slot, _)| slots.is_active(*slot)) {
        let held = lineup.entry(slot).or_insert(0);
        let more = (usual - *held).clamp(0, short);
        *held += more;
        short -= more;
    }
    *lineup.entry(slots.flex()).or_insert(0) += short;
    let spots = |id: &i64| lineup.get(id).filter(|&&n| n > 0).map(|&count| PlanSlot { slot_id: *id, count });
    slots.order().iter().filter_map(spots).collect()
}

/// Minimum-cost assignment of rows to columns (rows <= columns), the Hungarian method:
/// `result[row]` is the column it takes.
pub fn assign_min(cost: &[Vec<f64>]) -> Vec<usize> {
    let n = cost.len();
    if n == 0 {
        return Vec::new();
    }
    let m = cost[0].len();
    let mut u = vec![0.0; n + 1];
    let mut v = vec![0.0; m + 1];
    let mut p = vec![0usize; m + 1];
    let mut way = vec![0usize; m + 1];
    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0;
        let mut minv = vec![f64::INFINITY; m + 1];
        let mut used = vec![false; m + 1];
        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = f64::INFINITY;
            let mut j1 = 0;
            for j in 1..=m {
                if used[j] {
                    continue;
                }
                let cur = cost[i0 - 1][j - 1] - u[i0] - v[j];
                if cur < minv[j] {
                    minv[j] = cur;
                    way[j] = j0;
                }
                if minv[j] < delta {
                    delta = minv[j];
                    j1 = j;
                }
            }
            for j in 0..=m {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }
        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }
    let mut result = vec![usize::MAX; n];
    for j in 1..=m {
        if p[j] != 0 {
            result[p[j] - 1] = j - 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: i64, avg: f64, eligible: &[i64]) -> PlanCandidate {
        PlanCandidate { id, avg, eligible: eligible.to_vec() }
    }

    #[test]
    fn a_center_lands_at_c_and_the_best_fill_the_rest() {
        let slots = [PlanSlot { slot_id: 4, count: 1 }, PlanSlot { slot_id: 11, count: 1 }];
        let plan =
            plan_day(&[cand(1, 40.0, &[4, 11]), cand(2, 30.0, &[0, 11]), cand(3, 10.0, &[4, 11])], &slots, Sport::Nba);
        assert_eq!(plan.get(&1), Some(&4));
        assert_eq!(plan.get(&2), Some(&11));
        assert_eq!(plan.get(&3), None);
    }

    #[test]
    fn a_position_goes_before_the_wider_slot_whatever_its_id() {
        // Football's RB/WR is 3 and its WR 4.
        let slots = [PlanSlot { slot_id: 3, count: 1 }, PlanSlot { slot_id: 4, count: 1 }];
        let plan = plan_day(&[cand(1, 12.0, &[3, 4, 23])], &slots, Sport::Nfl);
        assert_eq!(plan.get(&1), Some(&4));
    }

    #[test]
    fn hungarian_finds_the_cheapest() {
        let cost = vec![vec![4.0, 1.0, 3.0], vec![2.0, 0.0, 5.0], vec![3.0, 2.0, 2.0]];
        assert_eq!(assign_min(&cost), vec![1, 0, 2]);
    }

    #[test]
    fn records_name_their_spots_and_ut_fills_the_rest() {
        let a: Vec<(i64, i64)> = vec![(1, 0), (2, 11), (3, 12)];
        let b: Vec<(i64, i64)> = vec![(1, 0), (2, 4), (4, 4)];
        let slots = recorded_slots(&[Some(&a), None, Some(&b)], Sport::Nba, 5);
        assert_eq!(
            slots,
            vec![
                PlanSlot { slot_id: 0, count: 1 },
                PlanSlot { slot_id: 4, count: 2 },
                PlanSlot { slot_id: 11, count: 2 }
            ]
        );
    }

    #[test]
    fn with_no_board_a_lineup_is_the_sports_usual_one() {
        let spots = |slots: Vec<PlanSlot>| slots.iter().map(|s| (s.slot_id, s.count)).collect::<Vec<_>>();
        assert_eq!(spots(active_slots(None, Sport::Nba, 10)), [(11, 10)]);
        // QB, RB, WR, TE, FLEX, D/ST and K.
        let usual = [(0, 1), (2, 2), (4, 2), (6, 1), (23, 1), (16, 1), (17, 1)];
        assert_eq!(spots(active_slots(None, Sport::Nfl, 9)), usual);
        // A week in which nobody kicked, and a league that starts a tenth player.
        let stood: Vec<(i64, i64)> = vec![(1, 0), (2, 2), (3, 2), (4, 4), (5, 4), (6, 6), (7, 23), (8, 16)];
        assert_eq!(spots(recorded_slots(&[Some(&stood)], Sport::Nfl, 9)), usual);
        let ten = recorded_slots(&[Some(&stood)], Sport::Nfl, 10);
        assert_eq!(ten.iter().find(|s| s.slot_id == 23).map(|s| s.count), Some(2));
    }
}
