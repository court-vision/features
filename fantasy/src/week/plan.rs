//! Planning one day's lineup: the best seating of the players who play, the league's active
//! slots, and the exact assignment that seats a previewed free agent. Ported from the Week desk's
//! `lib/week-grid.ts` (`planDay`, `activeSlots`, `recordedSlots`, `assignMin`).

use std::collections::{BTreeMap, HashMap};

use super::board::{is_active_slot, LineupState, SLOT_ORDER, UTIL_SLOT_ID};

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
/// seated form a matroid). Specific slots are tried before flexible ones.
pub fn plan_day(cands: &[PlanCandidate], slots: &[PlanSlot]) -> HashMap<i64, i64> {
    let mut sorted_slots = slots.to_vec();
    sorted_slots.sort_by_key(|s| s.slot_id);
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

/// The league's active slots (PG ... UT), or `count` UT spots without a board.
pub fn active_slots(state: Option<&LineupState>, count: i64) -> Vec<PlanSlot> {
    match state {
        None => vec![PlanSlot { slot_id: UTIL_SLOT_ID, count }],
        Some(s) => s
            .slots
            .iter()
            .filter(|d| is_active_slot(d.slot_id) && d.count > 0)
            .map(|d| PlanSlot { slot_id: d.slot_id, count: d.count })
            .collect(),
    }
}

/// The active spots finished days' records name (each as often as one day filled it), for when no
/// board says. A spot left empty on every day still exists, so UT spots make up any shortfall.
pub fn recorded_slots(lineups: &[Option<&[(i64, i64)]>], count: i64) -> Vec<PlanSlot> {
    let mut most: BTreeMap<i64, i64> = BTreeMap::new();
    for lineup in lineups.iter().flatten() {
        let mut held: BTreeMap<i64, i64> = BTreeMap::new();
        for (_, slot) in lineup.iter() {
            if is_active_slot(*slot) {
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
    let short = count - most.values().sum::<i64>();
    if short > 0 {
        *most.entry(UTIL_SLOT_ID).or_insert(0) += short;
    }
    SLOT_ORDER.iter().filter_map(|id| most.get(id).map(|&count| PlanSlot { slot_id: *id, count })).collect()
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
        let plan = plan_day(&[cand(1, 40.0, &[4, 11]), cand(2, 30.0, &[0, 11]), cand(3, 10.0, &[4, 11])], &slots);
        assert_eq!(plan.get(&1), Some(&4));
        assert_eq!(plan.get(&2), Some(&11));
        assert_eq!(plan.get(&3), None);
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
        let slots = recorded_slots(&[Some(&a), None, Some(&b)], 5);
        assert_eq!(
            slots,
            vec![
                PlanSlot { slot_id: 0, count: 1 },
                PlanSlot { slot_id: 4, count: 2 },
                PlanSlot { slot_id: 11, count: 2 }
            ]
        );
    }
}
