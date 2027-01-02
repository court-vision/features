//! Our own stream solver against HiGHS on made-up plans that use every rule at once: small enough for
//! HiGHS to be quick, random enough to meet the corners the recorded calls don't. Both must be proven
//! best, level on points, adds and adds today, and break no rule.

use optimizer::stream_plan::{plan_streams, plan_streams_by, Plan, PlanRequest, RestPlayer, Solvers, Streamer, UNIT};
use sport::Sport;

/// The same numbers on every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n) as i64
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// The slots of a point guard, shooting guard, small forward, power forward and center, UT included.
const SLOTS: [&[i64]; 5] = [&[0, 5, 11], &[1, 5, 11], &[2, 6, 11], &[3, 6, 11], &[4, 11]];

fn made_up(r: &mut Random) -> PlanRequest {
    let days = 2 + r.below(6) as usize;
    let spots = 1 + r.below(4) as usize;
    let mut next_id = 0;
    let mut player = |r: &mut Random, holds: bool| {
        next_id += 1;
        let position = r.below(5);
        // few distinct values, so that plans are often level
        let level = 10 + 5 * r.below(6);
        let some_days = |r: &mut Random| (0..days as i64).filter(|_| r.one_in(6)).collect::<Vec<_>>();
        Streamer {
            player_id: next_id,
            values: (0..days).map(|_| if r.one_in(2) { 0.0 } else { level as f64 + r.below(3) as f64 / 2.0 }).collect(),
            eligible: SLOTS[position as usize].to_vec(),
            available_from: if holds || !r.one_in(4) { 0 } else { r.below(days as u64) },
            position: Some(position),
            no_add: if r.one_in(5) { some_days(r) } else { vec![] },
            kept: if holds && r.one_in(5) { some_days(r) } else { vec![] },
            starts: vec![],
            kinds: vec![],
            by_day: vec![],
        }
    };
    let holders: Vec<Streamer> = (0..spots).map(|_| player(r, true)).collect();
    let free_agents = 4 + r.below(12);
    let candidates = (0..free_agents).map(|_| player(r, false)).collect();
    let rest = |r: &mut Random, id: i64| RestPlayer {
        player_id: 1000 + id,
        value: if r.one_in(2) { 0.0 } else { (15 + r.below(30)) as f64 },
        eligible: SLOTS[r.below(5) as usize].to_vec(),
        starts: 0.0,
    };
    let rest_by_day = (0..days).map(|_| (0..6).map(|id| rest(r, id)).collect()).collect();
    let day_limits = r.one_in(3).then(|| (0..days).map(|_| (!r.one_in(3)).then(|| r.below(3))).collect());
    let position_room = r.one_in(3).then(|| {
        let limited = 1 + r.below(2);
        (0..limited).map(|at| (at, (0..days).map(|_| r.below(3)).collect())).collect()
    });
    PlanRequest {
        holders,
        candidates,
        rest_by_day,
        sport: Sport::Nba,
        slot_counts: vec![(0, 1), (1, 1), (2, 1), (4, 1), (5, 1), (6, 1), (11, 2), (12, 4)],
        adds: (!r.one_in(5)).then(|| r.below(8)),
        starts_left: None,
        day_limits,
        rehold_after: 1 + r.below(5),
        position_room,
        time_limit: 10.0,
    }
}

/// What a plan is judged on: hundredths of a point, adds, adds today.
fn level(plan: &Plan) -> (i64, usize, usize) {
    ((plan.value / UNIT).round() as i64, plan.adds, plan.switches.iter().filter(|s| s.day == 0).count())
}

/// Every rule of the request, checked from who holds the spots each day.
fn check(req: &PlanRequest, plan: &Plan) -> Result<(), String> {
    let spots = req.holders.len();
    let days = req.rest_by_day.len();
    let on = |day: usize| -> Vec<i64> { (0..spots).map(|k| plan.spots[k][day]).collect() };
    let player = |id: i64| req.holders.iter().chain(&req.candidates).find(|p| p.player_id == id).unwrap();
    // the day before the first is the spots' players now
    let holds = |id: i64, day: i64| match day {
        -1 => req.holders.iter().any(|h| h.player_id == id),
        _ => on(day as usize).contains(&id),
    };
    let mut adds = 0;
    for day in 0..days {
        let held = on(day);
        let mut added = 0;
        for (k, &id) in held.iter().enumerate() {
            if held[..k].contains(&id) {
                return Err(format!("day {day}: {id} in two spots"));
            }
            if holds(id, day as i64 - 1) {
                continue;
            }
            added += 1;
            if player(id).no_add.contains(&(day as i64)) || (day as i64) < player(id).available_from {
                return Err(format!("day {day}: {id} can't be added"));
            }
            // dropped on a day less than the wait ago: held the day before it
            let back = (1..req.rehold_after).any(|wait| day as i64 > wait - 1 && holds(id, day as i64 - wait - 1));
            if back {
                return Err(format!("day {day}: {id} is back too soon"));
            }
        }
        adds += added;
        if req.day_limits.as_ref().and_then(|l| l[day]).is_some_and(|most| added > most) {
            return Err(format!("day {day}: {added} adds"));
        }
        for holder in &req.holders {
            if holder.kept.contains(&(day as i64)) && !held.contains(&holder.player_id) {
                return Err(format!("day {day}: {} had to be kept", holder.player_id));
            }
        }
        for (position, room) in req.position_room.iter().flatten() {
            let at =
                |ids: Vec<i64>| ids.into_iter().filter(|&id| player(id).position == Some(*position)).count() as i64;
            let now = at(req.holders.iter().map(|h| h.player_id).collect());
            if at(held.clone()) > room[day].max(now) {
                return Err(format!("day {day}: too many at position {position}"));
            }
        }
    }
    if req.adds.is_some_and(|most| adds > most) {
        return Err(format!("{adds} adds"));
    }
    Ok(())
}

fn level_with_highs(cases: usize, mut make: impl FnMut() -> PlanRequest) {
    let (mut planned, mut gave_up) = (0, 0);
    for case in 0..cases {
        let req = make();
        let ours = plan_streams_by(&req, Solvers::Ours).unwrap();
        let highs = plan_streams_by(&req, Solvers::Highs).unwrap();
        assert!(highs.optimal, "case {case}: HiGHS didn't prove its plan");
        check(&req, &highs).unwrap_or_else(|rule| panic!("case {case}: HiGHS's plan, {rule}"));
        if !ours.optimal {
            gave_up += 1;
            continue;
        }
        planned += 1;
        check(&req, &ours).unwrap_or_else(|rule| panic!("case {case}: our plan, {rule}"));
        assert_eq!(level(&ours), level(&highs), "case {case}: {}", serde_json::to_string(&req).unwrap());
    }
    eprintln!("{planned} proven, {gave_up} given up");
    assert!(gave_up <= 4, "our solver gave up on {gave_up} small plans");
}

#[test]
fn our_solver_is_level_with_highs_under_every_rule() {
    let mut random = Random(20_261_224);
    level_with_highs(400, || made_up(&mut random));
}

const UTIL: i64 = 12;
const P: i64 = 13;

/// The same in baseball: some hit, some pitch, and some are the one on a day and the other on the next.
fn made_up_baseball(r: &mut Random) -> PlanRequest {
    let mut req = made_up(r);
    let days = req.rest_by_day.len();
    let slots = |position: i64| [&[UTIL, P][..], &[UTIL, P], &[UTIL], &[UTIL], &[P]][position as usize].to_vec();
    for p in req.holders.iter_mut().chain(&mut req.candidates) {
        p.eligible = slots(p.position.unwrap());
        p.kinds = (0..days).map(|_| (!r.one_in(4)).then(|| r.below(2))).collect();
    }
    req.rest_by_day.iter_mut().flatten().for_each(|p| p.eligible = slots(2 + r.below(3)));
    PlanRequest { sport: Sport::Mlb, slot_counts: vec![(UTIL, 3), (P, 2)], ..req }
}

#[test]
fn it_is_level_too_where_a_player_is_another_kind_on_another_day() {
    let mut random = Random(20_270_102);
    level_with_highs(200, || made_up_baseball(&mut random));
}

#[test]
fn one_who_pitches_that_day_doesnt_take_a_hitters_slot() {
    // A better pitcher has the only slot for one, and a poor hitter the only one for a hitter.
    let rest = |player_id, value, slot| RestPlayer { player_id, value, eligible: vec![slot], starts: 0.0 };
    let mut random = Random(1);
    let mut spot = |kinds: Vec<Option<i64>>| {
        let mut req = made_up_baseball(&mut random);
        let him =
            Streamer { player_id: 1, values: vec![20.0; 2], eligible: vec![UTIL, P], kinds, ..req.holders.remove(0) };
        let rest = vec![rest(10, 30.0, P), rest(11, 5.0, UTIL)];
        req = PlanRequest { holders: vec![him], candidates: vec![], rest_by_day: vec![rest; 2], ..req };
        (req.slot_counts, req.position_room, req.day_limits) = (vec![(UTIL, 1), (P, 1)], None, None);
        plan_streams(&req).unwrap().day_values
    };
    assert_eq!(spot(vec![Some(1), Some(0)]), [0.0, 15.0]);
    assert_eq!(spot(vec![]), [15.0, 15.0]);
}

#[test]
fn the_same_question_gets_the_same_plan() {
    let mut random = Random(7);
    for _ in 0..20 {
        let req = made_up(&mut random);
        let plan = || serde_json::to_value(plan_streams_by(&req, Solvers::OursThenHighs).unwrap()).unwrap();
        assert_eq!(plan(), plan());
    }
}
