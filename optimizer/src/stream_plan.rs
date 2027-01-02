//! Several streamed roster spots planned together: who should hold each of K spots on each
//! remaining day of the matchup, to make the most of the adds left.
//!
//! Two solvers can work the plan out. Our own (`stream_solver`) goes first and proves most plans best
//! in milliseconds. What it can't prove with the work it is allowed goes to HiGHS, a general solver,
//! which takes the plan as an integer program. Both make the most points, then the fewest adds, then the
//! fewest of them today; when several plans are level on all three they may pick different ones.
//!
//! The integer program is a port of the backend's `services/multi_stream_planner.py` (`plan_streams`
//! and `_plan`), built to give the same plan for the same input: the same columns and rows in the same
//! order, the same objective weights, the same HiGHS options and start, and the plan read back the
//! same way. The model and the reasoning behind it are documented there (as of backend commit
//! `203c502`, the last that has it); the comments here say only where the port has to take care to
//! match it.
//!
//! ```text
//! x[j,d]    player j holds a spot on day d (0/1)
//! a[j,d]    j is added on day d: a[j,d] >= x[j,d] - x[j,d-1]
//! y[p,t,d]  player p (the rest of the roster, or a spot's) starts in a slot of type t on day d
//! ```

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::lineup::{best_lineup_value, seat_list, slot_mask, DayPlayer, EPS};
use crate::milp::{self, Options, Rows, INF};
use crate::stream_limit;
use crate::stream_solver::{self, Held, Player, Problem, SLOTS};

/// Points are compared to the nearest this: the objective's weights are whole numbers.
pub const UNIT: f64 = 0.01;
/// A plan HiGHS hasn't proven by then is returned as found (`optimal` false).
pub const TIME_LIMIT_S: f64 = 10.0;
/// A request with less time than this goes straight to HiGHS, which keeps to it.
const OUR_TIME_S: f64 = 1.0;
/// More active seats than any fantasy lineup has: the bound on a request's `slot_counts`.
pub const MAX_SEATS: i64 = 64;
/// No projection comes near this many points; past it a value's UNITs stop being a usable coefficient.
pub const MAX_VALUE: f64 = 1e6;

/// A player who could hold a spot.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "PlanStreamer")]
pub struct Streamer {
    pub player_id: i64,
    /// What he is worth on each day if he plays: 0 with no game, or out.
    pub values: Vec<f64>,
    /// The active slots he may fill.
    pub eligible: Vec<i64>,
    /// The first day he can take a spot (waivers clearing); 0 for a spot's player now.
    #[serde(default)]
    pub available_from: i64,
    /// His default position, for the position limits.
    #[serde(default)]
    pub position: Option<i64>,
    /// The days he may not be added.
    #[serde(default)]
    pub no_add: Vec<i64>,
    /// The days he may not leave his spot; a free agent's are ignored.
    #[serde(default)]
    pub kept: Vec<i64>,
    /// The chance that he starts on each day, for a pitcher in a league that limits starts (`starts_left`); none
    /// without.
    #[serde(default)]
    pub starts: Vec<f64>,
    /// In a sport with more than one kind of player, which of them he is on each day
    /// (`sport::slots::Slots::player_kind`): of his slots he fills only that kind's. Any of them on a day without one,
    /// and on every day when this is left out.
    #[serde(default)]
    pub kinds: Vec<Option<i64>>,
    /// His slots on each day by `kinds`, once the request is read (`placed`).
    #[serde(skip)]
    pub by_day: Vec<Vec<i64>>,
}

impl Streamer {
    /// The slots he may fill on a day.
    fn fills(&self, day: usize) -> &[i64] {
        self.by_day.get(day).unwrap_or(&self.eligible)
    }

    /// Him in a day's lineup, at what he is worth there.
    pub(crate) fn on(&self, day: usize, value: f64) -> DayPlayer {
        day_player(self.player_id, value, self.fills(day))
    }
}

/// A player in the rest of the roster on one day.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct RestPlayer {
    pub player_id: i64,
    pub value: f64,
    pub eligible: Vec<i64>,
    /// The chance that he starts that day, as a spot's player has it (`PlanStreamer`).
    #[serde(default)]
    pub starts: f64,
}

/// Several streamed roster spots to plan together over the days left. Mappings travel as lists of
/// pairs, because their order sets the order of the model's rows.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct PlanRequest {
    /// Each spot's player now.
    pub holders: Vec<Streamer>,
    /// The free agents who could take one.
    pub candidates: Vec<Streamer>,
    /// The rest of the roster on each day.
    pub rest_by_day: Vec<Vec<RestPlayer>>,
    /// The sport whose slots these are; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    /// Each lineup slot and how many the league has.
    pub slot_counts: Vec<(i64, i64)>,
    /// The adds left; None: no limit.
    pub adds: Option<i64>,
    /// How many more starts the league's limit has room for when the first day begins (`stream_limit`); None: no limit.
    #[serde(default)]
    pub starts_left: Option<f64>,
    /// The adds each day allows; None: no limit.
    #[serde(default)]
    pub day_limits: Option<Vec<Option<i64>>>,
    /// Days before a player the plan drops can hold a spot again.
    #[serde(default = "default_rehold")]
    pub rehold_after: i64,
    /// For each position with a limit, the players the spots may hold at it on each day.
    #[serde(default)]
    pub position_room: Option<Vec<(i64, Vec<i64>)>>,
    /// Seconds before a plan is returned as found.
    #[serde(default = "default_time_limit")]
    pub time_limit: f64,
}

pub(crate) fn default_rehold() -> i64 {
    2
}

fn default_time_limit() -> f64 {
    TIME_LIMIT_S
}

/// One player holding a spot, from day `start` up to `end` (not included).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "PlanStretch")]
pub struct Stretch {
    pub player_id: i64,
    pub start: usize,
    pub end: usize,
    /// What he adds to each day's best lineup with the other spots' players in it, summed. Two spots
    /// competing for one seat can each be worth less than their players are together.
    pub value: f64,
}

/// A spot changing hands: `drop_id` out, `add_id` in, from `day` on.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "PlanSwitch")]
pub struct Switch {
    pub day: usize,
    pub spot: usize,
    pub drop_id: i64,
    pub add_id: i64,
}

/// Who should hold each streamed spot on each day.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "StreamPlan")]
pub struct Plan {
    /// Each spot's player now.
    pub holder_ids: Vec<i64>,
    /// `spots[k][d]`: who holds spot k on day d.
    pub spots: Vec<Vec<i64>>,
    /// Per spot, its players as runs in day order.
    pub stretches: Vec<Vec<Stretch>>,
    /// What the spots' players add to each day's best lineup.
    pub day_values: Vec<f64>,
    /// Their sum.
    pub value: f64,
    /// The same with the spots' players now kept every day.
    pub hold_value: f64,
    pub adds: usize,
    /// In day order.
    pub switches: Vec<Switch>,
    /// Proven best; false is the best found in the time limit.
    pub optimal: bool,
    /// `marginals[k][d]`: the stretches' values, day by day.
    pub marginals: Vec<Vec<f64>>,
    /// Per spot, what its player now would add if kept every day, the other spots as planned.
    pub hold_values: Vec<f64>,
    /// The free agents who could add to a day in a spot, by id.
    pub considered: Vec<i64>,
}

/// A request the planner refuses, with the backend's message.
#[derive(Debug)]
pub struct PlanError(pub String);

/// Python's `round()`: halves to even. Kept as a float: a whole number held exactly, as Python's
/// int is, however large.
fn units(value: f64) -> f64 {
    (value / UNIT).round_ties_even()
}

pub(crate) fn day_player(id: i64, value: f64, eligible: &[i64]) -> DayPlayer {
    DayPlayer { player_id: id, value, eligible: slot_mask(eligible) }
}

/// Who works the plan out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Solvers {
    /// Our own (`stream_solver`), and HiGHS for a plan it gives up on.
    OursThenHighs,
    /// Our own alone: a plan it gives up on comes back as every spot's player kept, not `optimal`.
    Ours,
    /// HiGHS alone: the answers the recorded plans hold, and the judge of ours.
    Highs,
}

pub fn plan_streams(req: &PlanRequest) -> Result<Plan, PlanError> {
    plan_streams_by(req, Solvers::OursThenHighs)
}

pub fn plan_streams_by(req: &PlanRequest, solvers: Solvers) -> Result<Plan, PlanError> {
    let req = placed(req)?;
    match req.starts_left {
        Some(left) => stream_limit::plan(&req, left, solvers),
        None => solve(&req, solvers),
    }
}

/// The request as the solvers read it. Its slots are only those that score and the league has, each at its place from 0
/// to `SLOTS` that they know it by: its ESPN id, or where an id is past the last place, its order among the league's.
fn placed(req: &PlanRequest) -> Result<PlanRequest, PlanError> {
    let table = req.sport.slots();
    let scores = |&&(slot, n): &&(i64, i64)| table.is_active(slot) && n > 0;
    let chance = |c: &f64| (0.0..=1.0).contains(c);
    let days = req.rest_by_day.len();
    let of_days = |p: &&Streamer| p.starts.is_empty() || p.starts.len() == days;
    let held = |p: &&Streamer| req.holders.iter().any(|h| h.player_id == p.player_id);
    let streamers = || req.holders.iter().chain(&req.candidates);
    if !streamers().all(|p| of_days(&p) && p.starts.iter().all(chance))
        || !req.rest_by_day.iter().flatten().all(|r| chance(&r.starts))
        || req.starts_left.is_some_and(|left| !left.is_finite())
    {
        return Err(PlanError("starts are a chance from 0 to 1 for each day of the horizon, and a number left".into()));
    }
    let known = |kind: &i64| (0..table.kinds() as i64).contains(kind);
    if !streamers().all(|p| (p.kinds.is_empty() || p.kinds.len() == days) && p.kinds.iter().flatten().all(known)) {
        return Err(PlanError("kinds are one of the sport's for each day of the horizon".into()));
    }
    let own: BTreeSet<i64> = req.slot_counts.iter().filter(scores).map(|&(slot, _)| slot).collect();
    if own.len() > SLOTS {
        return Err(PlanError(format!("a lineup can have at most {SLOTS} types of slot")));
    }
    let as_is = own.iter().all(|&slot| slot < SLOTS as i64);
    let place = |slot: i64| {
        let at = own.iter().position(|&s| s == slot)?;
        Some(if as_is { slot } else { at as i64 })
    };
    let slots = |eligible: &[i64]| eligible.iter().filter_map(|&slot| place(slot)).collect();
    let as_one = |p: &Streamer, kind: Option<i64>| {
        let his = |slot: &&i64| kind.is_none_or(|kind| table.player_kind(**slot) as i64 == kind);
        p.eligible.iter().filter(his).filter_map(|&slot| place(slot)).collect()
    };
    let streamer = |p: &Streamer| Streamer {
        by_day: p.kinds.iter().map(|&kind| as_one(p, kind)).collect(),
        eligible: slots(&p.eligible),
        ..p.clone()
    };
    let rest = |r: &RestPlayer| RestPlayer { eligible: slots(&r.eligible), ..r.clone() };
    Ok(PlanRequest {
        holders: req.holders.iter().map(streamer).collect(),
        // whoever holds a spot is no candidate for one
        candidates: req.candidates.iter().filter(|p| !held(p)).map(streamer).collect(),
        rest_by_day: req.rest_by_day.iter().map(|day| day.iter().map(rest).collect()).collect(),
        slot_counts: req.slot_counts.iter().filter_map(|&(slot, n)| Some((place(slot)?, n))).collect(),
        ..req.clone()
    })
}

/// The plan, whatever a league's limit says.
pub(crate) fn solve(req: &PlanRequest, solvers: Solvers) -> Result<Plan, PlanError> {
    let horizon = req.rest_by_day.len();
    let spots = req.holders.len();
    if spots == 0 {
        return Err(PlanError("there must be at least one spot".into()));
    }
    let holder_ids: Vec<i64> = req.holders.iter().map(|h| h.player_id).collect();
    let holder_set: HashSet<i64> = holder_ids.iter().copied().collect();
    if holder_set.len() != spots {
        return Err(PlanError("a player can hold only one spot".into()));
    }
    let mut players: Vec<&Streamer> = req.holders.iter().collect();
    players.extend(&req.candidates);
    if players.iter().map(|p| p.player_id).collect::<HashSet<_>>().len() != players.len() {
        return Err(PlanError("a player can be a candidate only once".into()));
    }
    if players.iter().any(|p| p.values.len() != horizon) {
        return Err(PlanError("every player needs a value for each day of the horizon".into()));
    }
    if players.iter().any(|p| p.available_from < 0) {
        return Err(PlanError("available_from can't be negative".into()));
    }
    let limits: Vec<Option<i64>> = req.day_limits.clone().unwrap_or_else(|| vec![None; horizon]);
    if limits.len() != horizon {
        return Err(PlanError("day_limits needs one entry per day of the horizon".into()));
    }
    if req.rehold_after < 1 {
        return Err(PlanError(format!("rehold_after must be at least 1 day, not {}", req.rehold_after)));
    }
    let room: Vec<(i64, Vec<i64>)> = req.position_room.clone().unwrap_or_default();
    if room.iter().any(|(_, days)| days.len() != horizon) {
        return Err(PlanError("position_room needs one entry per day of the horizon".into()));
    }
    let room_of: HashMap<i64, &Vec<i64>> = room.iter().map(|(p, d)| (*p, d)).collect();

    // The backend sends a dict, so a slot comes once; and no roster has more than a few dozen seats.
    if req.slot_counts.iter().map(|&(s, _)| s).collect::<HashSet<_>>().len() != req.slot_counts.len() {
        return Err(PlanError("a slot can be listed only once".into()));
    }
    // the seats, in the order the backend's dict holds them (it orders the capacity rows)
    let seats: Vec<(i64, i64)> = req.slot_counts.iter().copied().filter(|&(_, n)| n > 0).collect();
    if seats.iter().fold(0i64, |total, &(_, n)| total.saturating_add(n)) > MAX_SEATS {
        return Err(PlanError(format!("a lineup can have at most {MAX_SEATS} seats")));
    }
    let mut values =
        players.iter().flat_map(|p| p.values.iter()).chain(req.rest_by_day.iter().flatten().map(|r| &r.value));
    if values.any(|v| v.is_nan() || v.abs() > MAX_VALUE) {
        return Err(PlanError(format!("a value must be a number of points no bigger than {MAX_VALUE}")));
    }
    // HiGHS refuses a negative limit and would then run without one
    if req.time_limit.is_nan() || req.time_limit < 0.0 {
        return Err(PlanError("time_limit can't be negative".into()));
    }
    let seat_of: HashMap<i64, i64> = seats.iter().copied().collect();
    let lineup_seats = seat_list(&seats);

    let rest: Vec<Vec<DayPlayer>> = req
        .rest_by_day
        .iter()
        .map(|day| day.iter().map(|r| day_player(r.player_id, r.value, &r.eligible)).collect())
        .collect();
    let bases: Vec<f64> = rest.iter().map(|r| best_lineup_value(r, &lineup_seats)).collect();
    let mut held_at: HashMap<Option<i64>, i64> = HashMap::new();
    for h in &req.holders {
        *held_at.entry(h.position).or_default() += 1;
    }

    let may_hold = |p: &Streamer, d: usize| -> bool {
        match p.position.and_then(|pos| room_of.get(&pos)) {
            None => true,
            Some(days) => days[d].max(*held_at.get(&p.position).unwrap_or(&0)) > 0,
        }
    };
    let adds_to = |p: &Streamer, d: usize| -> bool {
        if p.values[d] <= EPS || !p.fills(d).iter().any(|s| seat_of.contains_key(s)) {
            return false;
        }
        let mut day = rest[d].clone();
        day.push(p.on(d, p.values[d]));
        best_lineup_value(&day, &lineup_seats) - bases[d] > EPS
    };

    let day_caps: Vec<i64> = limits
        .iter()
        .map(|lim| match lim {
            None => spots as i64,
            Some(l) => (*l).min(spots as i64).max(0),
        })
        .collect();
    let cap_sum: i64 = day_caps.iter().sum();
    let most_adds = match req.adds {
        None => cap_sum,
        Some(a) => cap_sum.min(a.max(0)),
    };

    // A free agent who adds nothing to any day he could hold a spot is worth nothing in one; he can
    // still be the one a position limit needs to fill a spot (by position, if limited).
    let mut starters: Vec<&Streamer> = Vec::new();
    let mut groups: Vec<(Option<i64>, Vec<&Streamer>)> = Vec::new();
    for p in &players[spots..] {
        let days: Vec<usize> = (p.available_from as usize..horizon).filter(|&d| may_hold(p, d)).collect();
        if days.iter().any(|&d| adds_to(p, d)) {
            starters.push(p);
        } else if !room.is_empty() && !days.is_empty() {
            let key = p.position.filter(|pos| room_of.contains_key(pos));
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, g)) => g.push(p),
                None => groups.push((key, vec![p])),
            }
        }
    }
    let considered: BTreeSet<i64> = starters.iter().map(|p| p.player_id).collect();
    let mut chosen: Vec<&Streamer> = players[..spots].to_vec();
    chosen.extend(starters.iter().copied());
    for (_, mut g) in groups {
        g.sort_by_key(|p| (p.available_from, p.player_id));
        chosen.extend(g.into_iter().take(most_adds.max(0) as usize));
    }
    let players = chosen;
    let keep_all: Vec<Vec<i64>> = vec![holder_ids.clone(); horizon];
    if horizon == 0 || most_adds == 0 || players.len() == spots {
        return Ok(read_plan(req, &players, &keep_all, &rest, &lineup_seats, true, &considered));
    }

    let mut time_left = req.time_limit;
    if solvers != Solvers::Highs {
        let started = Instant::now();
        // our solver counts its work and not the time, so a request with less than a second goes to HiGHS
        let problem =
            (req.time_limit >= OUR_TIME_S).then(|| problem(req, &players, &seats, &day_caps, most_adds, &room));
        if let Some(held) = problem.flatten().and_then(|p| stream_solver::solve(&p)) {
            let ids = |day: &Held| day[..spots].iter().map(|&j| players[j as usize].player_id).collect();
            let held: Vec<Vec<i64>> = held.iter().map(ids).collect();
            return Ok(read_plan(req, &players, &held, &rest, &lineup_seats, true, &considered));
        }
        if solvers == Solvers::Ours {
            return Ok(read_plan(req, &players, &keep_all, &rest, &lineup_seats, false, &considered));
        }
        let spent = started.elapsed().as_secs_f64();
        time_left = (time_left - spent).max(0.0);
        tracing::info!(
            event = "stream_plan_to_highs",
            ms = spent * 1000.0,
            spots,
            days = horizon,
            adds = req.adds,
            players = players.len()
        );
    }

    let n = players.len();
    let mut m = Rows::default();
    let x: Vec<Vec<usize>> = players
        .iter()
        .enumerate()
        .map(|(j, p)| {
            (0..horizon).map(|d| m.col(if j < spots || d as i64 >= p.available_from { 1.0 } else { 0.0 })).collect()
        })
        .collect();
    for (j, p) in players[..spots].iter().enumerate() {
        for &d in &p.kept {
            if d >= 0 && (d as usize) < horizon {
                m.col_lower[x[j][d as usize]] = 1.0; // a keep: the spot's player holds a spot that day
            }
        }
    }
    // a spot's player is held going in: not added on day 0; nor anyone on a day Dime blocks him
    let a: Vec<Vec<usize>> = players
        .iter()
        .enumerate()
        .map(|(j, p)| {
            (0..horizon)
                .map(|d| m.col(if (j < spots && d == 0) || p.no_add.contains(&(d as i64)) { 0.0 } else { 1.0 }))
                .collect()
        })
        .collect();

    let mut points: Vec<(usize, f64)> = Vec::new(); // y column, its player's points that day in UNITs
    let mut seated: Vec<Vec<usize>> = vec![Vec::new(); seats.len() * horizon]; // [seat order][day]
    let seat_index: HashMap<i64, usize> = seats.iter().enumerate().map(|(i, &(s, _))| (s, i)).collect();

    let mut seat = |m: &mut Rows, value: f64, eligible: &[i64], d: usize, holds: Option<usize>| {
        let u = units(value);
        let mut ys = Vec::new();
        if u > 0.0 {
            let mut slots: Vec<i64> = eligible.to_vec();
            slots.sort_unstable();
            slots.dedup();
            for s in slots {
                if let Some(&si) = seat_index.get(&s) {
                    let y = m.col(1.0);
                    points.push((y, u));
                    seated[si * horizon + d].push(y);
                    ys.push(y);
                }
            }
        }
        if ys.is_empty() {
            return;
        }
        match holds {
            None => {
                let ones = vec![1.0; ys.len()];
                m.row(-INF, 1.0, &ys, &ones);
            }
            Some(xc) => {
                let mut cols = ys.clone();
                cols.push(xc);
                let mut coefs = vec![1.0; ys.len()];
                coefs.push(-1.0);
                m.row(-INF, 0.0, &cols, &coefs);
            }
        }
    };

    let ones_n = vec![1.0; n];
    for d in 0..horizon {
        for r in &req.rest_by_day[d] {
            seat(&mut m, r.value, &r.eligible, d, None);
        }
        for (j, p) in players.iter().enumerate() {
            if j < spots || d as i64 >= p.available_from {
                seat(&mut m, p.values[d], p.fills(d), d, Some(x[j][d]));
            }
        }
        let xs: Vec<usize> = (0..n).map(|j| x[j][d]).collect();
        m.row(spots as f64, spots as f64, &xs, &ones_n);
        if day_caps[d] < spots as i64 {
            let as_: Vec<usize> = (0..n).map(|j| a[j][d]).collect();
            m.row(-INF, day_caps[d] as f64, &as_, &ones_n);
        }
    }
    for (si, &(_, count)) in seats.iter().enumerate() {
        for d in 0..horizon {
            let ys = &seated[si * horizon + d];
            if ys.len() as i64 > count {
                let ones = vec![1.0; ys.len()];
                m.row(-INF, count as f64, ys, &ones);
            }
        }
    }
    let rehold = req.rehold_after as usize;
    for j in 0..n {
        let held_before = j < spots;
        for d in 0..horizon {
            if d > 0 {
                m.row(-INF, 0.0, &[x[j][d], x[j][d - 1], a[j][d]], &[1.0, -1.0, -1.0]);
            } else if !held_before {
                m.row(-INF, 0.0, &[x[j][0], a[j][0]], &[1.0, -1.0]);
            }
            for t in (d + 1)..horizon.min(d + rehold) {
                // dropped on day d (held the day before, not on d): not back on day t
                if d > 0 {
                    m.row(-INF, 1.0, &[x[j][d - 1], x[j][d], x[j][t]], &[1.0, -1.0, 1.0]);
                } else if held_before {
                    m.row(-INF, 0.0, &[x[j][t], x[j][0]], &[1.0, -1.0]);
                }
            }
        }
    }
    if req.adds.is_some() && most_adds < cap_sum {
        let every_add: Vec<usize> = (0..n).flat_map(|j| a[j].iter().copied()).collect();
        let ones = vec![1.0; every_add.len()];
        m.row(-INF, most_adds as f64, &every_add, &ones);
    }
    for (pos, days) in &room {
        let at: Vec<usize> = (0..n).filter(|&j| players[j].position == Some(*pos)).collect();
        let held = req.holders.iter().filter(|h| h.position == Some(*pos)).count() as i64;
        for (d, &r) in days.iter().enumerate() {
            if !at.is_empty() && r.max(held) < at.len() as i64 {
                let xs: Vec<usize> = at.iter().map(|&j| x[j][d]).collect();
                let ones = vec![1.0; xs.len()];
                m.row(-INF, r.max(held) as f64, &xs, &ones);
            }
        }
    }

    // points, then fewer adds, then fewer of them today: whole-number weights, each level worth
    // more than everything below it can add up to
    let today = (spots as i64).min(day_caps[0]).min(most_adds) + 1;
    let mut cost = vec![0.0; m.num_col()];
    // Python multiplies whole numbers exactly and rounds once into the float array; one f64 product
    // of two exact operands rounds the same way, and never wraps
    let weight = ((most_adds + 1) * today) as f64;
    for &(y, u) in &points {
        cost[y] = u * weight;
    }
    for j in 0..n {
        for d in 0..horizon {
            cost[a[j][d]] = -((today + if d == 0 { 1 } else { 0 }) as f64);
        }
    }
    let mut integer = vec![false; m.num_col()];
    let mut start = vec![0.0; m.num_col()];
    for j in 0..n {
        for d in 0..horizon {
            integer[x[j][d]] = true;
            if j < spots {
                start[x[j][d]] = 1.0; // keeping every spot's player is always a plan: start from it
            }
        }
    }
    let out = milp::maximize(
        &m,
        &cost,
        &integer,
        &start,
        &Options { time_limit: time_left, mip_rel_gap: 0.0, mip_abs_gap: 1.0 - 1e-6 },
    );
    if !out.feasible {
        return Ok(read_plan(req, &players, &keep_all, &rest, &lineup_seats, false, &considered));
    }
    let held: Vec<Vec<i64>> = (0..horizon)
        .map(|d| (0..n).filter(|&j| out.col_value[x[j][d]] > 0.5).map(|j| players[j].player_id).collect())
        .collect();
    Ok(read_plan(req, &players, &held, &rest, &lineup_seats, out.optimal, &considered))
}

/// The request as our solver takes it, in whole units; None when it can't. The rules are the ones the
/// integer program's rows hold.
fn problem(
    req: &PlanRequest,
    players: &[&Streamer],
    seats: &[(i64, i64)],
    day_caps: &[i64],
    most_adds: i64,
    room: &[(i64, Vec<i64>)],
) -> Option<Problem> {
    let (spots, days) = (req.holders.len(), day_caps.len());
    // the backend sends a dict, so a position comes once
    if room.iter().map(|r| r.0).collect::<HashSet<_>>().len() != room.len() {
        return None;
    }
    let mut seats_of = [0i64; SLOTS];
    seats.iter().for_each(|&(slot, n)| seats_of[slot as usize] = n);
    let slots = |eligible: &[i64]| {
        let there = eligible.iter().filter(|&&s| seats_of[s as usize] > 0);
        there.fold(0u16, |set, &s| set | 1 << s)
    };
    let bits = |of: &[i64]| of.iter().filter(|&&d| (0..64).contains(&d)).fold(0u64, |set, &d| set | 1 << d);
    let whole = |value: f64, slots: u16| if slots == 0 { 0 } else { units(value).max(0.0) as i64 };
    let players = players.iter().enumerate().map(|(j, p)| {
        let (slots, holds) = ((0..days).map(|d| slots(p.fills(d))).collect::<Vec<u16>>(), j < spots);
        Player {
            units: p.values.iter().zip(&slots).map(|(&v, &slots)| whole(v, slots)).collect(),
            slots,
            from: if holds { 0 } else { p.available_from as usize },
            no_add: bits(&p.no_add),
            kept: if holds { bits(&p.kept) } else { 0 },
            position: room.iter().position(|r| Some(r.0) == p.position),
        }
    });
    let rest = req.rest_by_day.iter().map(|day| {
        let player = |r: &RestPlayer| (whole(r.value, slots(&r.eligible)), slots(&r.eligible));
        day.iter().map(player).filter(|r| r.0 > 0).collect()
    });
    let held_now = |position: i64| req.holders.iter().filter(|h| h.position == Some(position)).count() as i64;
    let add_cost = (spots as i64).min(day_caps[0]).min(most_adds) + 1;
    Some(Problem {
        spots,
        days,
        players: players.collect(),
        rest: rest.collect(),
        seats: seats_of,
        day_caps: day_caps.to_vec(),
        adds: most_adds,
        rehold: req.rehold_after.min(days as i64 + 1) as usize,
        room: room.iter().map(|(at, days)| days.iter().map(|&r| r.max(held_now(*at))).collect()).collect(),
        weight: (most_adds + 1) * add_cost,
        add_cost,
    })
}

/// The plan from who holds a spot each day, its values recomputed from the lineups (`_plan`). A
/// spot whose player leaves takes one who arrives that day at the same position when there is one,
/// then the lowest id first.
fn read_plan(
    req: &PlanRequest,
    players: &[&Streamer],
    held: &[Vec<i64>],
    rest: &[Vec<DayPlayer>],
    seats: &[i64],
    optimal: bool,
    considered: &BTreeSet<i64>,
) -> Plan {
    let by_id: HashMap<i64, &Streamer> = players.iter().map(|p| (p.player_id, *p)).collect();
    let bases: Vec<f64> = rest.iter().map(|r| best_lineup_value(r, seats)).collect();
    let worth = |d: usize, ids: &[i64]| -> f64 {
        if ids.is_empty() {
            return 0.0;
        }
        let mut day = rest[d].clone();
        for pid in ids {
            let p = by_id[pid];
            day.push(p.on(d, p.values[d]));
        }
        (best_lineup_value(&day, seats) - bases[d]).max(0.0)
    };

    let mut now: Vec<i64> = req.holders.iter().map(|h| h.player_id).collect();
    let mut rows: Vec<Vec<i64>> = Vec::new();
    let mut switches: Vec<Switch> = Vec::new();
    for (d, ids) in held.iter().enumerate() {
        let ids_set: HashSet<i64> = ids.iter().copied().collect();
        let now_set: HashSet<i64> = now.iter().copied().collect();
        let leaving: Vec<usize> = (0..now.len()).filter(|&k| !ids_set.contains(&now[k])).collect();
        let mut arriving: Vec<i64> = ids.iter().copied().filter(|pid| !now_set.contains(pid)).collect();
        arriving.sort_unstable();
        let mut takes: HashMap<usize, i64> = HashMap::new();
        for &k in &leaving {
            let pos = by_id[&now[k]].position;
            if let Some(i) = arriving.iter().position(|pid| by_id[pid].position == pos) {
                takes.insert(k, arriving.remove(i));
            }
        }
        let rest_leaving: Vec<usize> = leaving.iter().copied().filter(|k| !takes.contains_key(k)).collect();
        assert_eq!(rest_leaving.len(), arriving.len(), "every spot's leaver needs an arrival");
        for (k, pid) in rest_leaving.into_iter().zip(arriving) {
            takes.insert(k, pid);
        }
        for &k in &leaving {
            switches.push(Switch { day: d, spot: k, drop_id: now[k], add_id: takes[&k] });
            now[k] = takes[&k];
        }
        rows.push(now.clone());
    }
    let day_values: Vec<f64> = held.iter().enumerate().map(|(d, ids)| worth(d, ids)).collect();
    let mut stretches = Vec::new();
    let mut marginals = Vec::new();
    let mut hold_values = Vec::new();
    for (k, h) in req.holders.iter().enumerate() {
        let mut runs: Vec<Stretch> = Vec::new();
        let mut mine = Vec::new();
        let mut hold = 0.0;
        for (d, row) in rows.iter().enumerate() {
            let pid = row[k];
            let others: Vec<i64> = row.iter().copied().filter(|&o| o != pid).collect();
            let without = worth(d, &others);
            let value = day_values[d] - without;
            mine.push(value);
            hold += if pid == h.player_id {
                value
            } else {
                // a set, as Python's `{*others, holder}`: the holder may be back in another spot
                let mut with_holder = others.clone();
                if !with_holder.contains(&h.player_id) {
                    with_holder.push(h.player_id);
                }
                worth(d, &with_holder) - without
            };
            match runs.last_mut() {
                Some(last) if last.player_id == pid => {
                    last.end = d + 1;
                    last.value += value;
                }
                _ => runs.push(Stretch { player_id: pid, start: d, end: d + 1, value }),
            }
        }
        stretches.push(runs);
        marginals.push(mine);
        hold_values.push(hold);
    }
    let holder_ids: Vec<i64> = req.holders.iter().map(|h| h.player_id).collect();
    let value = day_values.iter().fold(0.0, |s, v| s + v);
    let hold_value = (0..rest.len()).map(|d| worth(d, &holder_ids)).fold(0.0, |s, v| s + v);
    Plan {
        spots: (0..holder_ids.len()).map(|k| rows.iter().map(|row| row[k]).collect()).collect(),
        holder_ids,
        stretches,
        day_values,
        value,
        hold_value,
        adds: switches.len(),
        switches,
        optimal,
        marginals,
        hold_values,
        considered: considered.iter().copied().collect(),
    }
}
