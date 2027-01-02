//! The stream planner under a league's limit on starts, held against every plan there is.
//!
//! Small weeks, with starts that are sure to happen: then what a plan comes to can be counted exactly, by every
//! lineup of every day, and so can the best of all plans.

use optimizer::lineup::{best_lineup_value, seat_list, slot_mask, DayPlayer};
use optimizer::stream_plan::{plan_streams, Plan, PlanRequest, RestPlayer, Streamer};
use sport::Sport;

const UTIL: i64 = 12;
const P: i64 = 13;
const DAYS: usize = 4;

/// The same numbers on every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn streamer(player_id: i64, slot: i64, values: [f64; DAYS], starts: bool) -> Streamer {
    let starts = values.iter().map(|&v| if starts && v > 0.0 { 1.0 } else { 0.0 }).collect();
    Streamer {
        player_id,
        values: values.to_vec(),
        eligible: vec![slot],
        available_from: 0,
        position: None,
        no_add: vec![],
        kept: vec![],
        starts,
        kinds: vec![],
        by_day: vec![],
    }
}

fn hitter(player_id: i64, values: [f64; DAYS]) -> Streamer {
    streamer(player_id, UTIL, values, false)
}

fn starter(player_id: i64, values: [f64; DAYS]) -> Streamer {
    streamer(player_id, P, values, true)
}

fn week(holder: Streamer, candidates: Vec<Streamer>, rest: &[Streamer], adds: i64, left: Option<f64>) -> PlanRequest {
    let day = |d: usize| {
        let on = |p: &Streamer| RestPlayer {
            player_id: p.player_id,
            value: p.values[d],
            eligible: p.eligible.clone(),
            starts: p.starts[d],
        };
        rest.iter().map(on).collect()
    };
    PlanRequest {
        holders: vec![holder],
        candidates,
        rest_by_day: (0..DAYS).map(day).collect(),
        sport: Sport::Mlb,
        slot_counts: vec![(UTIL, 1), (P, 2)],
        adds: Some(adds),
        starts_left: left,
        day_limits: None,
        rehold_after: DAYS as i64,
        position_room: None,
        time_limit: 10.0,
    }
}

/// What a spot's players come to with the rest of the roster, by the league's own rule: a day that begins with a
/// start left counts whole.
fn comes_to(req: &PlanRequest, spot: &[i64]) -> f64 {
    let seats = seat_list(&req.slot_counts);
    // the most a day can score with each number of starts made
    let day = |d: usize| -> Vec<f64> {
        let held = req.holders.iter().chain(&req.candidates).filter(|p| p.player_id == spot[d]);
        let held = held.map(|p| (p.player_id, p.values[d], p.starts[d] > 0.0, slot_mask(&p.eligible)));
        let rest = req.rest_by_day[d].iter().map(|r| (r.player_id, r.value, r.starts > 0.0, slot_mask(&r.eligible)));
        let all: Vec<_> = held.chain(rest).collect();
        let starters: Vec<i64> = all.iter().filter(|p| p.2 && p.1 > 0.0).map(|p| p.0).collect();
        let mut best = vec![0.0; starters.len() + 1];
        for used in 0..1u32 << starters.len() {
            let sits = |id: i64| starters.iter().position(|&s| s == id).is_some_and(|i| used & (1 << i) == 0);
            let plays = all.iter().filter(|p| !sits(p.0));
            let lineup: Vec<_> = plays.map(|p| DayPlayer { player_id: p.0, value: p.1, eligible: p.3 }).collect();
            let n = used.count_ones() as usize;
            best[n] = f64::max(best[n], best_lineup_value(&lineup, &seats));
        }
        best
    };
    let left = req.starts_left.unwrap_or(f64::INFINITY);
    let mut by_made = vec![(0usize, 0.0f64)];
    for d in 0..spot.len() {
        let lineups = day(d);
        let mut next: Vec<(usize, f64)> = vec![];
        for (made, so_far) in by_made {
            let open = if (made as f64) < left { lineups.len() } else { 1 };
            next.extend((0..open).map(|n| (made + n, so_far + lineups[n])));
        }
        by_made = next;
    }
    by_made.into_iter().map(|(_, value)| value).fold(0.0, f64::max)
}

/// Every way to hold the spot with the adds there are, nobody twice.
fn every_plan(req: &PlanRequest) -> Vec<Vec<i64>> {
    fn on(req: &PlanRequest, so_far: Vec<i64>, adds: i64, out: &mut Vec<Vec<i64>>) {
        if so_far.len() == DAYS {
            out.push(so_far);
            return;
        }
        let now = so_far.last().copied().unwrap_or(req.holders[0].player_id);
        on(req, [&so_far[..], &[now]].concat(), adds, out);
        for c in &req.candidates {
            let before = so_far.contains(&c.player_id);
            if adds > 0 && !before {
                on(req, [&so_far[..], &[c.player_id]].concat(), adds - 1, out);
            }
        }
    }
    let mut out = vec![];
    on(req, vec![], req.adds.unwrap(), &mut out);
    out
}

fn spot(plan: &Plan) -> &[i64] {
    &plan.spots[0]
}

#[test]
fn a_limit_that_isnt_reached_changes_nothing() {
    let rest = [starter(20, [9.0, 0.0, 0.0, 0.0])];
    let free = vec![starter(2, [0.0, 8.0, 0.0, 0.0]), hitter(3, [2.0, 2.0, 2.0, 2.0])];
    let req = |left| week(hitter(1, [1.0; 4]), free.clone(), &rest, 2, left);
    let (none, far) = (plan_streams(&req(None)).unwrap(), plan_streams(&req(Some(4.0))).unwrap());
    assert_eq!((&none.spots, none.value), (&far.spots, far.value));
    assert!(spot(&none).contains(&2));
}

#[test]
fn no_start_counts_once_the_limit_is_reached() {
    let free = vec![starter(2, [0.0, 8.0, 0.0, 0.0]), hitter(3, [2.0, 2.0, 2.0, 2.0])];
    let plan = plan_streams(&week(hitter(1, [1.0; 4]), free, &[], 2, Some(0.0))).unwrap();
    assert_eq!(spot(&plan), [3, 3, 3, 3]);
    assert_eq!(plan.value, 8.0);
}

#[test]
fn a_start_is_worth_what_it_adds_over_the_one_whose_place_it_takes() {
    // Two starts are left and the team has two good ones later: an early start would leave room for one of them
    let rest = [starter(20, [0.0, 0.0, 12.0, 0.0]), starter(21, [0.0, 0.0, 0.0, 11.0])];
    let free = vec![starter(2, [10.0, 0.0, 0.0, 0.0]), hitter(3, [2.0, 2.0, 2.0, 2.0])];
    let req = |left| week(hitter(1, [1.0; 4]), free.clone(), &rest, 1, Some(left));
    assert_eq!(spot(&plan_streams(&req(2.0)).unwrap()), [3, 3, 3, 3]);
    // with a third there is room for all
    assert_eq!(spot(&plan_streams(&req(3.0)).unwrap())[0], 2);
}

#[test]
fn the_day_that_reaches_the_limit_is_filled() {
    // One start is left. The day it is made on counts whole, so a second start that day is free
    let rest = [starter(20, [0.0, 0.0, 12.0, 0.0])];
    let free = vec![starter(2, [0.0, 0.0, 7.0, 0.0]), starter(3, [0.0, 9.0, 0.0, 0.0])];
    let plan = plan_streams(&week(hitter(1, [1.0; 4]), free, &rest, 1, Some(1.0))).unwrap();
    assert_eq!(spot(&plan)[2], 2);
}

#[test]
fn a_plan_says_it_is_the_best_only_where_the_limit_isnt_in_its_way() {
    let rest = [starter(20, [0.0, 0.0, 12.0, 0.0]), starter(21, [0.0, 0.0, 0.0, 11.0])];
    let free = vec![starter(2, [10.0, 0.0, 0.0, 0.0]), hitter(3, [2.0, 2.0, 2.0, 2.0])];
    let optimal = |left| plan_streams(&week(hitter(1, [1.0; 4]), free.clone(), &rest, 1, Some(left))).unwrap().optimal;
    assert!(optimal(3.0) && optimal(0.0) && !optimal(2.0));
}

#[test]
fn whoever_holds_a_spot_is_counted_once_though_he_is_named_among_the_free() {
    let holder = starter(1, [10.0, 10.0, 0.0, 0.0]);
    let free = [hitter(3, [0.0, 6.0, 0.0, 0.0])];
    let plan = |free: Vec<Streamer>| plan_streams(&week(holder.clone(), free, &[], 1, Some(2.0))).unwrap();
    let twice = plan([&free[..], std::slice::from_ref(&holder)].concat());
    assert_eq!((spot(&twice)[..2].to_vec(), twice.value), (vec![1, 1], 20.0));
    assert_eq!(spot(&plan(free.to_vec())), spot(&twice));
}

#[test]
fn a_start_that_all_but_never_happens_has_no_price() {
    let mut holder = starter(1, [1.0, 1.0, 0.0, 0.0]);
    holder.starts[1] = 1e-310;
    let free = vec![hitter(3, [0.0, 0.0, 2.0, 0.0])];
    let plan = plan_streams(&week(holder, free, &[], 1, Some(1.0))).unwrap();
    assert!(plan.value >= 3.0, "{}", plan.value);
}

#[test]
fn its_plans_are_near_the_best_there_are() {
    let mut dice = Dice(7);
    let (mut best, mut found, mut blind, mut worst) = (0.0, 0.0, 0.0, 0.0f64);
    for _ in 0..400 {
        let mut someone = |id: i64, pitches: bool| {
            let mut values = [0.0; DAYS];
            if pitches {
                values[dice.below(DAYS as u64) as usize] = 4.0 + dice.below(100) as f64 / 10.0;
                starter(id, values)
            } else {
                values
                    .iter_mut()
                    .for_each(|v| *v = if dice.below(5) == 0 { 0.0 } else { 1.0 + dice.below(25) as f64 / 10.0 });
                hitter(id, values)
            }
        };
        let holder = someone(1, false);
        let free: Vec<Streamer> = (2..7).map(|id| someone(id, id < 5)).collect();
        let rest: Vec<Streamer> = (20..25).map(|id| someone(id, id < 24)).collect();
        let left = 1.0 + dice.below(4) as f64;
        let req = week(holder, free, &rest, 1 + dice.below(3) as i64, Some(left));
        let most = every_plan(&req).iter().map(|p| comes_to(&req, p)).fold(0.0, f64::max);
        let his = comes_to(&req, spot(&plan_streams(&req).unwrap()));
        let unaware = plan_streams(&PlanRequest { starts_left: None, ..req.clone() }).unwrap();
        assert!(his <= most + 1e-6, "a plan that isn't one of them all: {his} of {most}");
        worst = worst.max((most - his) / most);
        best += most;
        found += his;
        blind += comes_to(&req, spot(&unaware));
    }
    println!(
        "{:.2}% short of the best on average, {:.1}% at worst; {:.2}% without the limit",
        100.0 * (1.0 - found / best),
        100.0 * worst,
        100.0 * (1.0 - blind / best)
    );
    assert!(found > 0.99 * best && worst < 0.15, "{found} of {best}, {worst} at worst");
    assert!(found > blind);
}
