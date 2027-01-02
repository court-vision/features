//! A solver written for one problem: several streamed roster spots planned together
//! (`stream_plan`). It gives the plan HiGHS gives, or one exactly level with it, many times faster on
//! the plans the streaming line asks for, and gives up on the few it can't prove best with the work it
//! is allowed. `stream_plan` tries it first and hands HiGHS what it gives up on.
//!
//! **The idea.** The spots only get in each other's way through a few shared things: the lineup's
//! seats each day, one player in two spots at once, a player back too soon after he was dropped, a
//! day's limit on adds, a position's room. Put a price on each of those, and each spot can be planned
//! alone, day by day, exactly. The number of adds is not priced: every spot is planned for each number
//! of adds it could use, and the adds are then shared out the best way. What the spots make together
//! at those prices, plus what the shared things cost, is a ceiling: no plan is worth more. (This is
//! Lagrangian relaxation.)
//!
//! **The rounds.** Each round
//! 1. moves the prices to lower the ceiling (`bound`),
//! 2. builds a plan along the prices, then betters it one spot at a time (`search`, `polish`),
//! 3. strikes out every player and day that no plan better than the best one so far can use
//!    (`bound`), which usually leaves 20 to 40 of 120 players, and
//! 4. looks for a better plan among what is left, best chance first (`search`).
//!
//! A plan's worth is a whole number, so the best plan so far is proven best as soon as the ceiling is
//! less than one above it, or when the search has looked at everything that could beat it.
//!
//! **Always the same answer.** The work allowed is counted, not timed (`Work`): the same question
//! gets the same plan on any machine, however busy it is.

mod bound;
mod day;
mod polish;
mod search;

use std::collections::HashMap;

use bound::{InPlay, Prices, Tables};
use day::DayLineup;

/// The most spots planned here; more go to HiGHS.
pub(crate) const MAX_SPOTS: usize = 8;
/// The most days, one bit each.
const MAX_DAYS: usize = 63;
/// The most types of slot a lineup has here, 0 to 15 (`stream_plan::placed`).
pub(crate) const SLOTS: usize = 16;
/// The most adds shared out among the spots when they can run out.
const MOST_ADDS: usize = 32;
/// The most cells in the largest table, by player, day and adds left: 16 MB. A wide league's whole
/// season comes to half of it.
const MOST_CELLS: usize = 2_000_000;
/// Past this a plan's worth is too big for the ceiling, a sum of floats, to be trusted to `SLACK`.
const TOO_BIG: f64 = 1e10;
/// How far the ceiling may be off from rounding: a gap has to be this much under one to prove a plan.
const SLACK: f64 = 1e-3;
/// More rounds than any plan proven with the work allowed has taken.
const ROUNDS: usize = 60;
/// The work a plan is given, in nanoseconds (`Work`): about half a second.
const WORK: u64 = 500_000_000;
/// The same when the adds can't run out. HiGHS is quick on those, and this solver often isn't: with
/// the adds free, many plans are level on points and only the adds, which count for next to nothing
/// in the ceiling, tell them apart.
const WORK_WHEN_FREE: u64 = 50_000_000;

/// No player: an unused place in `Held`, or a player no longer in play.
const NOBODY: u16 = u16::MAX;

/// Who holds the spots on one day, as places in `Problem::players`, lowest first; `NOBODY` past the last.
pub(crate) type Held = [u16; MAX_SPOTS];

pub(crate) struct Player {
    /// His units each day; 0 on a day he can't start.
    pub units: Vec<i64>,
    /// The slots he may fill each day, of those the league has.
    pub slots: Vec<u16>,
    /// The first day he can hold a spot.
    pub from: usize,
    /// The days he may not be added, and those he may not leave his spot, one bit each.
    pub no_add: u64,
    pub kept: u64,
    /// His position's place in `Problem::room`, when it is limited.
    pub position: Option<usize>,
}

/// The plan to find: who holds each of the spots on each day.
pub(crate) struct Problem {
    pub spots: usize,
    pub days: usize,
    /// The spots' players now, spot by spot, then the free agents.
    pub players: Vec<Player>,
    /// The rest of the roster each day: units, and the slots he may fill.
    pub rest: Vec<Vec<(i64, u16)>>,
    /// The seats of each slot type.
    pub seats: [i64; SLOTS],
    /// The adds each day allows, at most one per spot, and the adds in all.
    pub day_caps: Vec<i64>,
    pub adds: i64,
    /// Days before a dropped player can hold a spot again.
    pub rehold: usize,
    /// For each limited position, the most players the spots may hold at it each day.
    pub room: Vec<Vec<i64>>,
    /// A plan's worth: its units times `weight`, less `add_cost` for each add and one more for each
    /// add on the first day. So points come first, then fewer adds, then fewer of them today.
    pub weight: i64,
    pub add_cost: i64,
}

impl Problem {
    /// Whether this solver takes it on.
    fn fits(&self) -> bool {
        let most = |units: i64| units as f64 * self.weight as f64;
        let day = |d: usize| {
            let best = self.players.iter().map(|p| p.units[d]).max().unwrap_or(0) * self.spots as i64;
            most(best + self.rest[d].iter().map(|r| r.0).sum::<i64>())
        };
        (1..=MAX_SPOTS).contains(&self.spots)
            && (1..=MAX_DAYS).contains(&self.days)
            && self.players.len() < NOBODY as usize
            && (self.adds_never_run_out() || self.adds <= MOST_ADDS as i64)
            && self.cells() <= MOST_CELLS
            && (0..self.days).map(day).sum::<f64>() < TOO_BIG
    }

    /// How many cells the largest table has, a limited position taking a player's place.
    fn cells(&self) -> usize {
        let rows = if self.adds_never_run_out() { 1 } else { self.adds as usize + 1 };
        (self.players.len() + self.room.len()) * self.days * rows
    }

    /// The limit on adds is no limit: every day could use all it allows.
    fn adds_never_run_out(&self) -> bool {
        self.adds >= self.day_caps.iter().sum()
    }

    fn cost(&self, day: usize) -> i64 {
        self.add_cost + i64::from(day == 0)
    }

    /// The spots' players now.
    fn now(&self) -> Held {
        let mut held = [NOBODY; MAX_SPOTS];
        (0..self.spots).for_each(|k| held[k] = k as u16);
        held
    }

    fn kept_on(&self, day: usize) -> impl Iterator<Item = u16> + '_ {
        (0..self.spots).filter(move |&k| self.players[k].kept >> day & 1 == 1).map(|k| k as u16)
    }

    /// Whether every position has room for these players that day.
    fn has_room(&self, day: usize, held: &[u16]) -> bool {
        let at = |limit: usize| held.iter().filter(|&&j| self.players[j as usize].position == Some(limit)).count();
        self.room.iter().enumerate().all(|(limit, room)| at(limit) as i64 <= room[day])
    }

    /// Checks a plan against every rule, from the plan alone. A broken rule gives the day, and the
    /// player when the rule is that he can't be added then.
    fn check(&self, plan: &[Held]) -> Result<(), Broken> {
        let mut before = self.now();
        let mut adds = 0;
        for (d, held) in plan.iter().enumerate() {
            let held = &held[..self.spots];
            let broken = Broken { day: d, added: None };
            if held.windows(2).any(|pair| pair[0] >= pair[1]) || held.iter().any(|&j| j as usize >= self.players.len())
            {
                return Err(broken);
            }
            let mut today = 0;
            for &j in held.iter().filter(|j| !before.contains(j)) {
                let player = &self.players[j as usize];
                // held within the wait: he was dropped too recently to be back
                let held_then = |lag: usize| match d.checked_sub(lag) {
                    Some(then) => plan[then].contains(&j),
                    None => lag == d + 1 && (j as usize) < self.spots,
                };
                if d < player.from || player.no_add >> d & 1 == 1 || (2..=self.rehold).any(held_then) {
                    return Err(Broken { day: d, added: Some(j) });
                }
                today += 1;
            }
            adds += today;
            let keeps = self.kept_on(d).all(|j| held.contains(&j));
            if today > self.day_caps[d] || adds > self.adds || !keeps || !self.has_room(d, held) {
                return Err(broken);
            }
            before = plan[d];
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Broken {
    day: usize,
    added: Option<u16>,
}

/// The work left, in nanoseconds on the service's machines, near enough. Counted instead of timed, so
/// a busy machine gives the same answers as an idle one.
struct Work {
    left: u64,
}

impl Work {
    fn spend(&mut self, nanoseconds: usize) {
        self.left = self.left.saturating_sub(nanoseconds as u64);
    }

    fn is_spent(&self) -> bool {
        self.left == 0
    }
}

/// The lineups: each day's rest of the roster, and what sets of spot players add to it.
struct Days<'a> {
    p: &'a Problem,
    rest: Vec<DayLineup>,
    known: Vec<HashMap<Held, i64>>,
}

impl<'a> Days<'a> {
    fn new(p: &'a Problem) -> Self {
        let lineup = |rest: &Vec<(i64, u16)>| {
            let mut lineup = DayLineup::new(&p.seats);
            rest.iter().for_each(|&(units, slots)| lineup.add(units, slots));
            lineup
        };
        Days { p, rest: p.rest.iter().map(lineup).collect(), known: vec![HashMap::new(); p.days] }
    }

    /// The day's best lineup with these players in it.
    fn lineup_with(&self, day: usize, held: impl Iterator<Item = u16>) -> DayLineup {
        let mut lineup = self.rest[day].clone();
        for j in held {
            let player = &self.p.players[j as usize];
            lineup.add(player.units[day], player.slots[day]);
        }
        lineup
    }

    /// The units the spots' players add to the day.
    fn units(&mut self, day: usize, held: &Held) -> i64 {
        if let Some(&units) = self.known[day].get(held) {
            return units;
        }
        let with = self.lineup_with(day, held[..self.p.spots].iter().copied()).total;
        let units = with - self.rest[day].total;
        self.known[day].insert(*held, units);
        units
    }

    /// What a plan is worth (`Problem::weight`).
    fn worth(&mut self, plan: &[Held]) -> i64 {
        let mut before = self.p.now();
        let mut worth = 0;
        for (d, held) in plan.iter().enumerate() {
            let adds = held[..self.p.spots].iter().filter(|j| !before.contains(j)).count() as i64;
            worth += self.units(d, held) * self.p.weight - adds * self.p.cost(d);
            before = *held;
        }
        worth
    }
}

/// A plan and what it is worth.
struct Best {
    plan: Vec<Held>,
    worth: i64,
}

impl Best {
    fn offer(&mut self, plan: Vec<Held>, worth: i64) {
        if worth > self.worth {
            *self = Best { plan, worth };
        }
    }

    /// What a better plan is worth at least, less what the ceiling may be off by.
    fn to_beat(&self) -> f64 {
        self.worth as f64 + 1.0 - SLACK
    }
}

struct Solver<'a> {
    p: &'a Problem,
    days: Days<'a>,
    play: InPlay,
    prices: Prices,
    tables: Tables,
    work: Work,
}

/// The best plan, proven: who holds the spots each day. None when it isn't proven with the work
/// allowed, or the problem is past what this solver takes.
pub(crate) fn solve(p: &Problem) -> Option<Vec<Held>> {
    if !p.fits() {
        return None;
    }
    let plan = Solver::new(p).run()?;
    // the plan is checked from scratch: one that broke a rule would be a mistake in here, and HiGHS
    // answers instead
    if let Err(broken) = p.check(&plan) {
        tracing::error!(event = "stream_solver_broke_a_rule", ?broken);
        debug_assert!(false, "the plan breaks a rule: {broken:?}");
        return None;
    }
    Some(plan)
}

impl<'a> Solver<'a> {
    fn new(p: &'a Problem) -> Self {
        let days = Days::new(p);
        let play = InPlay::new(p);
        let prices = Prices::new(p, &play, &days.rest);
        let tables = Tables::new(p, &play);
        let work = Work { left: if p.adds_never_run_out() { WORK_WHEN_FREE } else { WORK } };
        Solver { p, days, play, prices, tables, work }
    }

    fn run(mut self) -> Option<Vec<Held>> {
        // keeping every spot's player is always a plan: start from it
        let plan = vec![self.p.now(); self.p.days];
        let mut best = Best { worth: self.days.worth(&plan), plan };
        let (plan, worth) = self.polish(best.plan.clone());
        best.offer(plan, worth);
        let mut pace = 1.0;
        for round in 0..ROUNDS {
            if self.work.is_spent() {
                return None;
            }
            // the first round only strikes out who is hopeless at the starting prices
            if round > 0 {
                self.lower_ceiling(best.worth, if round == 1 { 100 } else { 250 }, &mut pace);
            }
            let mut ceiling = self.fill_tables();
            if round > 0 && ceiling >= best.to_beat() {
                if let Some(plan) = self.along_the_prices(1 << (round / 3).min(6)) {
                    let (plan, worth) = self.polish(plan);
                    best.offer(plan, worth);
                }
            }
            if ceiling >= best.to_beat() && self.strike_out(best.to_beat()) {
                ceiling = self.fill_tables();
            }
            if ceiling < best.to_beat() {
                return Some(best.plan);
            }
            if round == 0 && self.play.n > 40 {
                continue; // too many players left to search at prices nobody has moved yet
            }
            match self.search(best.to_beat(), 8 << round.min(12)) {
                search::Found::Better(plan) => return Some(plan),
                search::Found::Nothing => return Some(best.plan),
                search::Found::TooMuch => {}
            }
        }
        None
    }
}
