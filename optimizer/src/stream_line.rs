//! The streaming line for a window of matchups: your players against the free agents optimal
//! streaming would pick up, with each matchup's adds.
//!
//! A port of the backend's `services/streaming_line.py` (`matchup_line` and what it calls), built to
//! give the same line for the same input. The reasoning is documented there (as of backend
//! commit `203c502`, the last that has it); the comments here say only where the port has to take
//! care to match it.
//!
//! What the port adds is order: `matchup_line` solves one lane count after another and one matchup
//! after another, but every lane count's plan depends only on the inputs, and so does every
//! matchup's. So a matchup runs in three stages (`start`, `LaneJob::after_lanes`, `LowJob::finish`)
//! with the plans between them handed to whoever solves them: one after another here
//! (`matchup_line`), all at once on the service.
//!
//! The backend works out every player's expected points per day (and a free agent's expected games)
//! and sends them as they are; nothing here reads a schedule or a projection.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::lineup::{best_lineup_value, is_active, seat_list, slot_mask, DayPlayer, EPS};
use crate::stream_plan::{
    plan_streams_by, Plan, PlanError, PlanRequest, RestPlayer, Solvers, Streamer, MAX_SEATS, MAX_VALUE, TIME_LIMIT_S,
};

/// The most lanes tried for one matchup.
pub const MAX_LANES: i64 = 6;
/// A lane worth running adds at least this much to the matchup's total.
pub const MIN_GAIN: f64 = 1.0;
/// More matchups or lanes than any window asks for: the bounds on a request.
pub const MAX_MATCHUPS: usize = 32;
pub const MOST_LANES: i64 = 16;

fn default_max_lanes() -> i64 {
    MAX_LANES
}

/// One of your players (the backend's `LinePlayer`), with his expected points on each day of the window.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct LinePlayer {
    pub player_id: i64,
    /// His points per game (`proj.value`): the tie-break when two players are worth the same.
    pub per_game: f64,
    pub eligible: Vec<i64>,
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub on_ir: bool,
    pub values: Vec<f64>,
}

/// A free agent (the backend's `LineFreeAgent`), with his expected points and games on each day.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct LineFreeAgent {
    pub player_id: i64,
    pub eligible: Vec<i64>,
    /// The first day he can hold a spot (a day number, as `days`), when waivers hold him.
    #[serde(default)]
    pub available_on: Option<i64>,
    pub values: Vec<f64>,
    /// His chance to play on each day his team plays; 0 on the others.
    pub games: Vec<f64>,
}

/// One matchup: its days are `days[start..end]` of the window.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct LineMatchup {
    pub start: usize,
    pub end: usize,
    pub adds: Option<i64>,
}

/// `matchup_line`'s arguments for every matchup of a window. Mappings travel as lists of pairs in
/// the order the backend's dicts hold them.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct LineRequest {
    /// The window's days as day numbers (any count of days from a fixed day, ascending).
    pub days: Vec<i64>,
    pub players: Vec<LinePlayer>,
    pub free_agents: Vec<LineFreeAgent>,
    pub matchups: Vec<LineMatchup>,
    pub slot_counts: Vec<(i64, i64)>,
    #[serde(default = "crate::stream_plan::default_rehold")]
    pub rehold_after: i64,
    #[serde(default = "default_max_lanes")]
    pub max_lanes: i64,
    #[serde(default)]
    pub time_limit: Option<f64>,
}

impl LineRequest {
    /// Matchup `m` alone: a request of its days and what everyone is worth on them, which is all its
    /// line is worked out from. Its answer is the window's for that matchup.
    pub fn part(&self, m: usize) -> LineRequest {
        let LineMatchup { start, end, adds } = self.matchups[m];
        let days = start..end;
        LineRequest {
            days: self.days[days.clone()].to_vec(),
            players: self
                .players
                .iter()
                .map(|p| LinePlayer {
                    player_id: p.player_id,
                    per_game: p.per_game,
                    eligible: p.eligible.clone(),
                    protected: p.protected,
                    on_ir: p.on_ir,
                    values: p.values[days.clone()].to_vec(),
                })
                .collect(),
            free_agents: self
                .free_agents
                .iter()
                .map(|f| LineFreeAgent {
                    player_id: f.player_id,
                    eligible: f.eligible.clone(),
                    available_on: f.available_on,
                    values: f.values[days.clone()].to_vec(),
                    games: f.games[days.clone()].to_vec(),
                })
                .collect(),
            matchups: vec![LineMatchup { start: 0, end: days.len(), adds }],
            slot_counts: self.slot_counts.clone(),
            rehold_after: self.rehold_after,
            max_lanes: self.max_lanes,
            time_limit: self.time_limit,
        }
    }
}

/// The kth lane: who holds it now, what the plan with k lanes totals and what the kth adds to it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "LineLane")]
pub struct Lane {
    pub lane: usize,
    pub holder: i64,
    pub total: f64,
    pub gain: f64,
    /// The adds the plan with k lanes makes.
    pub adds: usize,
    pub optimal: bool,
}

/// One matchup's streaming line: the points a game a pickup is worth to your lineup.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
pub struct MatchupLine {
    /// The days planned.
    pub days: usize,
    /// The adds the lanes could use; None: no limit.
    pub adds: Option<i64>,
    /// The team's total with no lanes.
    pub base: f64,
    /// One per lane count tried, from 1.
    pub lanes: Vec<Lane>,
    /// The lanes worth running.
    pub worth_running: usize,
    /// The pickups' points per game; None with no adds, or nobody picked up.
    pub line: Option<f64>,
    /// The bottom of the band; None: no pickup left there.
    pub line_low: Option<f64>,
    /// The pickups' expected games behind `line`.
    pub games: f64,
    /// The same for `line_low`.
    pub low_games: f64,
    /// Your players whose spots the plan streams.
    pub streamed: Vec<i64>,
    /// Each player of yours and what he adds to your lineup over the rest of the roster.
    pub worth: Vec<(i64, f64)>,
}

/// Python's `round(x, 1)`: to the nearest tenth of the float's exact value, halves to even. Rust's
/// fixed-precision formatting rounds the same way, and the shortest float reads back as Python's.
pub fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().expect("a formatted float reads back")
}

/// Refuses what the backend never sends, before any work.
pub fn check(req: &LineRequest) -> Result<(), PlanError> {
    let n = req.days.len();
    let err = |m: &str| Err(PlanError(m.into()));
    if req.matchups.len() > MAX_MATCHUPS {
        return Err(PlanError(format!("a window can have at most {MAX_MATCHUPS} matchups")));
    }
    if req.max_lanes > MOST_LANES {
        return Err(PlanError(format!("max_lanes can be at most {MOST_LANES}")));
    }
    if req.matchups.iter().any(|m| m.start > m.end || m.end > n) {
        return err("a matchup's days must be a run of the window's days");
    }
    // a free agent's waiver day is counted in days from his matchup's first, as Python counts it
    if req.matchups.iter().any(|m| req.days[m.start..m.end].windows(2).any(|w| w[1] != w[0].saturating_add(1))) {
        return err("a matchup's days must be consecutive");
    }
    if req.rehold_after < 1 {
        return Err(PlanError(format!("rehold_after must be at least 1 day, not {}", req.rehold_after)));
    }
    if req.players.iter().any(|p| p.values.len() != n) || req.free_agents.iter().any(|f| f.values.len() != n) {
        return err("every player needs a value for each day of the window");
    }
    if req.free_agents.iter().any(|f| f.games.len() != n) {
        return err("every free agent needs his games for each day of the window");
    }
    let finite = |v: &f64| v.is_finite();
    let all_finite = req.players.iter().all(|p| p.per_game.is_finite() && p.values.iter().all(finite))
        && req.free_agents.iter().all(|f| f.values.iter().all(finite) && f.games.iter().all(finite));
    if !all_finite {
        return err("every value must be a number");
    }
    if req.slot_counts.iter().map(|&(s, _)| s).collect::<HashSet<_>>().len() != req.slot_counts.len() {
        return err("a slot can be listed only once");
    }
    let seats = req.slot_counts.iter().filter(|&&(s, n)| is_active(s) && n > 0);
    if seats.fold(0i64, |total, &(_, n)| total.saturating_add(n)) > MAX_SEATS {
        return Err(PlanError(format!("a lineup can have at most {MAX_SEATS} seats")));
    }
    let big = |v: &f64| v.abs() > MAX_VALUE;
    if req.players.iter().any(|p| p.values.iter().any(big)) || req.free_agents.iter().any(|f| f.values.iter().any(big))
    {
        return Err(PlanError(format!("a value must be a number of points no bigger than {MAX_VALUE}")));
    }
    if let Some(t) = req.time_limit {
        if t.is_nan() || t < 0.0 {
            return err("time_limit can't be negative");
        }
    }
    Ok(())
}

/// One day's lineup of `players` (`_lineup`): the best lineup of those who score.
fn lineup(players: &[DayPlayer], seats: &[i64]) -> f64 {
    let scoring: Vec<DayPlayer> = players.iter().copied().filter(|p| p.value > 0.0).collect();
    best_lineup_value(&scoring, seats)
}

/// The day players of `who` on window day `d`.
fn day_row(who: &[&LinePlayer], d: usize) -> Vec<DayPlayer> {
    who.iter()
        .map(|p| DayPlayer { player_id: p.player_id, value: p.values[d], eligible: slot_mask(&p.eligible) })
        .collect()
}

/// What each player adds to the lineup over the rest of the roster over the matchup's days
/// (`worth_to_lineup`), in the players' order.
fn worth_to_lineup(req: &LineRequest, days: std::ops::Range<usize>, seats: &[i64]) -> Vec<(i64, f64)> {
    let active: Vec<&LinePlayer> = req.players.iter().filter(|p| !p.on_ir).collect();
    let mut out: Vec<(i64, f64)> = req.players.iter().map(|p| (p.player_id, 0.0)).collect();
    let at: HashMap<i64, usize> = out.iter().enumerate().map(|(i, &(id, _))| (id, i)).collect();
    for d in days {
        let row = day_row(&active, d);
        let whole = lineup(&row, seats);
        for (i, p) in active.iter().enumerate() {
            if row[i].value > 0.0 {
                let mut without = row.clone();
                without.remove(i);
                out[at[&p.player_id]].1 += whole - lineup(&without, seats);
            }
        }
    }
    out
}

/// The spots' holders or the candidates as the planner takes them (`_streamers`), over the days.
fn holders(who: &[&LinePlayer], days: std::ops::Range<usize>) -> Vec<Streamer> {
    who.iter()
        .map(|p| Streamer {
            player_id: p.player_id,
            values: p.values[days.clone()].to_vec(),
            eligible: p.eligible.clone(),
            available_from: 0,
            position: None,
            no_add: vec![],
            kept: vec![],
            starts: vec![],
            kinds: vec![],
            by_day: vec![],
        })
        .collect()
}

/// Everything a matchup carries between its stages.
#[derive(Clone, Debug)]
struct Matchup {
    days: std::ops::Range<usize>,
    adds: Option<i64>,
    seats: Vec<i64>,
    base: f64,
    worth: Vec<(i64, f64)>,
    /// non-protected active players, weakest first
    order: Vec<usize>,
    /// the active players
    active: Vec<usize>,
    pool: Vec<Streamer>,
    /// free agents not on the roster: index in the request by id
    fa_by_id: HashMap<i64, usize>,
}

/// What a matchup needs next.
pub enum Stage {
    Done(MatchupLine),
    Lanes(LaneJob),
}

pub enum AfterLanes {
    Done(MatchupLine),
    Low(Box<LowJob>),
}

/// The plans for 1 to `count` lanes, one request each, independent of each other.
pub struct LaneJob {
    pub requests: Vec<PlanRequest>,
    m: Matchup,
}

/// The plan with one add fewer and the best pickup gone, for the bottom of the band.
pub struct LowJob {
    pub request: PlanRequest,
    m: Matchup,
    lanes: Vec<Lane>,
    running: usize,
    line: f64,
    games: f64,
    streamed: Vec<i64>,
}

impl Matchup {
    fn rounded_worth(&self) -> Vec<(i64, f64)> {
        self.worth.iter().map(|&(id, v)| (id, round1(v))).collect()
    }

    fn players<'a>(&self, req: &'a LineRequest, idx: &[usize]) -> Vec<&'a LinePlayer> {
        idx.iter().map(|&i| &req.players[i]).collect()
    }

    /// The rest of the roster each day, every player kept (`DayPlayer`s, zero values included).
    fn rest_by_day(&self, req: &LineRequest, rest: &[usize]) -> Vec<Vec<RestPlayer>> {
        self.days
            .clone()
            .map(|d| {
                rest.iter()
                    .map(|&i| {
                        let p = &req.players[i];
                        RestPlayer {
                            player_id: p.player_id,
                            value: p.values[d],
                            eligible: p.eligible.clone(),
                            starts: 0.0,
                        }
                    })
                    .collect()
            })
            .collect()
    }

    fn rest_of(&self, k: usize) -> Vec<usize> {
        let held: HashSet<usize> = self.order[..k].iter().copied().collect();
        self.active.iter().copied().filter(|i| !held.contains(i)).collect()
    }

    fn request(&self, req: &LineRequest, k: usize, pool: Vec<Streamer>, adds: Option<i64>) -> PlanRequest {
        PlanRequest {
            holders: holders(&self.players(req, &self.order[..k]), self.days.clone()),
            candidates: pool,
            rest_by_day: self.rest_by_day(req, &self.rest_of(k)),
            sport: Sport::Nba,
            slot_counts: req.slot_counts.clone(),
            adds,
            starts_left: None,
            day_limits: None,
            rehold_after: req.rehold_after,
            position_room: None,
            time_limit: req.time_limit.unwrap_or(TIME_LIMIT_S),
        }
    }

    /// The team's total with a plan: the rest's best lineup each day plus what the plan adds (`_total`).
    fn total(&self, req: &LineRequest, plan: &Plan, rest: &[usize]) -> f64 {
        let who = self.players(req, rest);
        let base = self.days.clone().fold(0.0, |sum, d| sum + lineup(&day_row(&who, d), &self.seats));
        base + plan.value
    }

    /// The points and expected games of the free agents a plan picks up (`_pickups`).
    fn pickups(&self, req: &LineRequest, plan: &Plan) -> (f64, f64) {
        let (mut points, mut games) = (0.0, 0.0);
        for spot in &plan.stretches {
            for run in spot {
                let Some(&f) = self.fa_by_id.get(&run.player_id) else { continue };
                let fa = &req.free_agents[f];
                for d in run.start..run.end {
                    let w = self.days.start + d;
                    // the backend adds only the days his team plays; on the others both are 0
                    points += fa.values[w];
                    games += fa.games[w];
                }
            }
        }
        (points, games)
    }

    fn empty(&self) -> MatchupLine {
        MatchupLine {
            days: self.days.len(),
            adds: self.adds,
            base: round1(self.base),
            lanes: vec![],
            worth_running: 0,
            line: None,
            line_low: None,
            games: 0.0,
            low_games: 0.0,
            streamed: vec![],
            worth: self.rounded_worth(),
        }
    }
}

fn per_game(points: f64, games: f64) -> Option<f64> {
    (games > EPS).then(|| points / games)
}

/// Matchup `m`'s first stage: its base and worth, and the plans to solve (none when it has no days,
/// no adds or no free agent).
pub fn start(req: &LineRequest, m: usize) -> Stage {
    let LineMatchup { start, end, adds } = req.matchups[m];
    let days = start..end;
    let scoring: Vec<(i64, i64)> = req.slot_counts.iter().copied().filter(|&(s, _)| is_active(s)).collect();
    let seats = seat_list(&scoring);
    let worth = worth_to_lineup(req, days.clone(), &seats);
    let active: Vec<usize> = (0..req.players.len()).filter(|&i| !req.players[i].on_ir).collect();
    let who: Vec<&LinePlayer> = active.iter().map(|&i| &req.players[i]).collect();
    let base = days.clone().fold(0.0, |sum, d| sum + lineup(&day_row(&who, d), &seats));
    let worth_of: HashMap<i64, f64> = worth.iter().copied().collect();
    let mut order: Vec<usize> = active.iter().copied().filter(|&i| !req.players[i].protected).collect();
    order.sort_by(|&a, &b| {
        let (pa, pb) = (&req.players[a], &req.players[b]);
        // Python's tuple order: -0.0 and 0.0 are equal there, so not total_cmp
        let cmp = |x: f64, y: f64| x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal);
        cmp(worth_of[&pa.player_id], worth_of[&pb.player_id])
            .then(cmp(pa.per_game, pb.per_game))
            .then(pa.player_id.cmp(&pb.player_id))
    });
    let lanes_cap = adds.unwrap_or(req.max_lanes);
    let count = (order.len() as i64).min(req.max_lanes).min(lanes_cap);
    let on_roster: HashSet<i64> = req.players.iter().map(|p| p.player_id).collect();
    let mut mu =
        Matchup { days: days.clone(), adds, seats, base, worth, order, active, pool: vec![], fa_by_id: HashMap::new() };
    if days.is_empty() || count <= 0 {
        return Stage::Done(mu.empty());
    }
    let first_day = req.days[start];
    for (i, f) in req.free_agents.iter().enumerate() {
        if on_roster.contains(&f.player_id) {
            continue;
        }
        mu.fa_by_id.insert(f.player_id, i);
        let from = f.available_on.map_or(0, |on| on.saturating_sub(first_day).max(0));
        if from >= days.len() as i64 {
            continue;
        }
        mu.pool.push(Streamer {
            player_id: f.player_id,
            values: f.values[days.clone()].to_vec(),
            eligible: f.eligible.clone(),
            available_from: from,
            position: None,
            no_add: vec![],
            kept: vec![],
            starts: vec![],
            kinds: vec![],
            by_day: vec![],
        });
    }
    if mu.pool.is_empty() {
        return Stage::Done(mu.empty());
    }
    let requests = (1..=count as usize).map(|k| mu.request(req, k, mu.pool.clone(), adds)).collect();
    Stage::Lanes(LaneJob { requests, m: mu })
}

impl LaneJob {
    /// The lanes from their plans (one per request, in order); then the line, and the plan for the
    /// bottom of its band when there is a line.
    pub fn after_lanes(self, req: &LineRequest, plans: Vec<Plan>) -> AfterLanes {
        let m = self.m;
        let mut lanes = Vec::with_capacity(plans.len());
        let mut previous = m.base;
        for (i, plan) in plans.iter().enumerate() {
            let k = i + 1;
            let rest = m.rest_of(k);
            let total = m.total(req, plan, &rest);
            lanes.push(Lane {
                lane: k,
                holder: req.players[m.order[k - 1]].player_id,
                total: round1(total),
                gain: round1(total - previous),
                adds: plan.adds,
                optimal: plan.optimal,
            });
            previous = total;
        }
        // the base unrounded, the lanes' totals rounded, as the backend compares them
        let totals: Vec<f64> = std::iter::once(m.base).chain(lanes.iter().map(|l| l.total)).collect();
        let best = totals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let running = totals.iter().position(|&t| t >= best - MIN_GAIN).expect("the best total is within reach");
        let at = running.max(1);
        let plan = &plans[at - 1];
        let (points, games) = if running > 0 { m.pickups(req, plan) } else { (0.0, 0.0) };
        let line = per_game(points, games);
        let held: HashSet<i64> = m.order[..running].iter().map(|&i| req.players[i].player_id).collect();
        let mut streamed: Vec<i64> = plan.switches.iter().map(|s| s.drop_id).filter(|id| held.contains(id)).collect();
        streamed.sort_unstable();
        streamed.dedup();

        let Some(line) = line else {
            return AfterLanes::Done(MatchupLine {
                days: m.days.len(),
                adds: m.adds,
                base: round1(m.base),
                lanes,
                worth_running: running,
                line: None,
                line_low: None,
                games,
                low_games: 0.0,
                streamed,
                worth: m.rounded_worth(),
            });
        };
        // one add fewer, and the free agent the plan gains most from taken by someone else: the
        // first to reach the most, in the order the plan's stretches list them (a dict's max)
        let mut gains: Vec<(i64, f64)> = vec![];
        for run in plan.stretches.iter().flatten() {
            if m.fa_by_id.contains_key(&run.player_id) {
                match gains.iter_mut().find(|(id, _)| *id == run.player_id) {
                    Some(g) => g.1 += run.value,
                    None => gains.push((run.player_id, 0.0 + run.value)),
                }
            }
        }
        let taken = gains.iter().fold(None::<(i64, f64)>, |best, &(id, g)| match best {
            Some((_, b)) if g <= b => best,
            _ => Some((id, g)),
        });
        let thinner: Vec<Streamer> =
            m.pool.iter().filter(|s| Some(s.player_id) != taken.map(|t| t.0)).cloned().collect();
        let low_adds = (plan.adds as i64 - 1).max(0);
        let request = m.request(req, at, thinner, Some(low_adds));
        AfterLanes::Low(Box::new(LowJob { request, m, lanes, running, line, games, streamed }))
    }
}

impl LowJob {
    pub fn finish(self, req: &LineRequest, low: Plan) -> MatchupLine {
        let (low_points, low_games) = self.m.pickups(req, &low);
        let line_low = per_game(low_points, low_games).map(|low_line| self.line.min(low_line));
        MatchupLine {
            days: self.m.days.len(),
            adds: self.m.adds,
            base: round1(self.m.base),
            lanes: self.lanes,
            worth_running: self.running,
            line: Some(round1(self.line)),
            line_low: line_low.map(round1),
            games: self.games,
            low_games,
            streamed: self.streamed,
            worth: self.m.rounded_worth(),
        }
    }
}

/// Matchup `m`'s line, its plans solved one after another: the backend's `matchup_line`.
pub fn matchup_line(req: &LineRequest, m: usize) -> Result<MatchupLine, PlanError> {
    matchup_line_by(req, m, Solvers::OursThenHighs)
}

/// `matchup_line` with the plans worked out by these solvers.
pub fn matchup_line_by(req: &LineRequest, m: usize, solvers: Solvers) -> Result<MatchupLine, PlanError> {
    let plan_streams = |job: &PlanRequest| plan_streams_by(job, solvers);
    match start(req, m) {
        Stage::Done(line) => Ok(line),
        Stage::Lanes(job) => {
            let plans = job.requests.iter().map(plan_streams).collect::<Result<Vec<_>, _>>()?;
            match job.after_lanes(req, plans) {
                AfterLanes::Done(line) => Ok(line),
                AfterLanes::Low(low) => {
                    let plan = plan_streams(&low.request)?;
                    Ok(low.finish(req, plan))
                }
            }
        }
    }
}
