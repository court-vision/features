//! The stream planner in a league that limits the starts a matchup counts (baseball's).
//!
//! A day that begins below the limit counts whole, even where it goes over, and from the next day on nothing counts
//! (`fantasy::limits`). So the starts of a plan fall on the days up to the one that reaches the limit, and of the days
//! before that one they leave the limit at least one start.
//!
//! What one start keeps another from counting is put as a price on each ([`Priced`]): a start is worth what it is
//! expected to score less the price, a pitcher whose start isn't worth it sits, and the planner (`stream_plan::solve`)
//! knows nothing of a limit. The price is the lowest one at which the days before the last that counts make no more
//! starts than they may, yours and the spots' alike: about what the worst start that is made is worth. Each day that
//! could be the last is tried, and the plan that comes to the most stands.
//!
//! The chances are added up, so a limit holds on average. The lanes plan again before every day.
//!
//! The values in such a plan are net of the price: what a spot's player adds over the start that his takes the place of.

use std::time::Instant;

use crate::lineup::{best_lineup_value, seat_list, DayPlayer};
use crate::stream_plan::{day_player, solve, Plan, PlanError, PlanRequest, RestPlayer, Solvers, Streamer};

/// How near the price comes to the lowest that holds the limit, in points.
const NEAR: f64 = 0.1;
/// A price this much higher tells how many starts a lineup makes: each costs it as much more.
const A_LITTLE: f64 = 1e-4;
/// Starts are chances added up: this close to the most is the most.
const ROUNDED: f64 = 1e-3;

/// The request with a price on its starts.
struct Priced<'a> {
    req: &'a PlanRequest,
    price: f64,
    /// The last day whose starts count.
    last: usize,
}

impl Priced<'_> {
    /// What is left of a player's day; on the last day that counts a start takes nobody's place.
    fn net(&self, day: usize, value: f64, starts: f64) -> f64 {
        let price = match day.cmp(&self.last) {
            _ if starts <= 0.0 => return value,
            std::cmp::Ordering::Less => self.price,
            std::cmp::Ordering::Equal => 0.0,
            std::cmp::Ordering::Greater => return 0.0,
        };
        (value - price * starts).max(0.0)
    }

    fn request(&self) -> PlanRequest {
        let streamer = |p: &Streamer| {
            let day = |(d, &value): (usize, &f64)| self.net(d, value, p.starts.get(d).copied().unwrap_or(0.0));
            Streamer { values: p.values.iter().enumerate().map(day).collect(), ..p.clone() }
        };
        let rest = |(d, day): (usize, &Vec<RestPlayer>)| {
            day.iter().map(|r| RestPlayer { value: self.net(d, r.value, r.starts), ..r.clone() }).collect()
        };
        PlanRequest {
            holders: self.req.holders.iter().map(streamer).collect(),
            candidates: self.req.candidates.iter().map(streamer).collect(),
            rest_by_day: self.req.rest_by_day.iter().enumerate().map(rest).collect(),
            ..self.req.clone()
        }
    }

    /// What the lineups of some days come to with a plan's players in them.
    fn total(&self, plan: &Plan, days: std::ops::Range<usize>) -> f64 {
        let seats = seat_list(&self.req.slot_counts);
        let day = |d: usize| {
            let holds = |p: &&Streamer| plan.spots.iter().any(|spot| spot[d] == p.player_id);
            let spots = self.req.holders.iter().chain(&self.req.candidates).filter(holds);
            let spots = spots.map(|p| p.on(d, self.net(d, p.values[d], p.starts.get(d).copied().unwrap_or(0.0))));
            let net = |r: &RestPlayer| day_player(r.player_id, self.net(d, r.value, r.starts), &r.eligible);
            let rest = self.req.rest_by_day[d].iter().map(net);
            best_lineup_value(&spots.chain(rest).collect::<Vec<DayPlayer>>(), &seats)
        };
        days.map(day).fold(0.0, |all, day| all + day)
    }

    /// How many starts a plan makes before the last day that counts.
    fn made(&self, plan: &Plan) -> f64 {
        let dearer = Priced { price: self.price + A_LITTLE, ..*self };
        (self.total(plan, 0..self.last) - dearer.total(plan, 0..self.last)) / A_LITTLE
    }
}

/// The plan with `left` starts still to count, those of `req`'s days among them.
pub(crate) fn plan(req: &PlanRequest, left: f64, solvers: Solvers) -> Result<Plan, PlanError> {
    let began = Instant::now();
    let days = req.rest_by_day.len();
    let at = |last: usize, price: f64| {
        let priced = Priced { req, price, last };
        let time_limit = (req.time_limit - began.elapsed().as_secs_f64()).max(0.0);
        solve(&PlanRequest { time_limit, ..priced.request() }, solvers).map(|plan| (priced.made(&plan), plan))
    };
    if left <= 0.0 {
        return at(days, f64::MAX).map(|(_, plan)| plan);
    }
    let most = (left - 1.0).max(0.0) + ROUNDED;
    // no start is worth more than the best there is, and one that all but never happens takes nobody's place
    let spots = req.holders.iter().chain(&req.candidates);
    let worth = |(value, starts): (f64, f64)| if starts > ROUNDED { value / starts } else { 0.0 };
    let best = spots
        .flat_map(|p| p.values.iter().copied().zip(p.starts.iter().copied()))
        .chain(req.rest_by_day.iter().flatten().map(|r| (r.value, r.starts)))
        .map(worth)
        .fold(0.0, f64::max);

    let mut found: Option<(f64, Plan)> = None;
    for last in (0..days).rev() {
        let (made, mut plan) = at(last, 0.0)?;
        if made <= most && last + 1 == days {
            return Ok(plan); // the plan without a limit, and it keeps to it
        }
        let mut price = 0.0;
        if made > most {
            let (mut low, mut high) = (0.0, best);
            plan = at(last, high)?.1;
            while high - low > NEAR {
                let middle = (low + high) / 2.0;
                let (made, with) = at(last, middle)?;
                if made > most {
                    low = middle;
                } else {
                    (high, plan) = (middle, with);
                }
            }
            price = high;
        }
        let priced = Priced { req, price, last };
        let worth = priced.total(&plan, 0..days) + price * priced.made(&plan);
        if found.as_ref().is_none_or(|(most, _)| worth > *most + ROUNDED) {
            found = Some((worth, plan));
        }
    }
    // each was the best at its price, which doesn't prove that no other keeps to the limit with more
    found
        .map(|(_, plan)| Plan { optimal: false, ..plan })
        .ok_or_else(|| PlanError("there must be at least one day".into()))
}
