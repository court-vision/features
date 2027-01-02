//! The streamer list and the day's swap, priced by the engine ("Facts in Python, processing in
//! Rust", step 4b): the pricing and order of the backend's `StreamerService.find_streamers` and its
//! `daily_actions_service.suggest_transaction` (with `weigh_drop`), on the engine's prices.
//!
//! The backend reads the free agents from ESPN, their teams' game days in the matchup from its
//! calendar, our stored averages and the facts behind a drop (games in the board's window, the
//! season projection), and keeps the rules that are facts: who may be dropped, whether the roster
//! has an open seat, the position limits. This module prices and decides:
//!
//! - Each free agent's game days, each at the engine's expected points: his line under the league's
//!   weights times the chance he plays, to 2 decimals as the desks show them. He is priced only when
//!   every one of his game days is one of his team's nights in the engine, from the fantasy day to
//!   `REACH_DAYS` on (the backend's `live_prices` rule); otherwise he keeps the stored average
//!   (`projected: false`).
//! - The list's order: what one pickup is expected to score. In the week's list, every game he has
//!   left in the matchup; in a day's list, that day, and the next too on a back-to-back (he is still
//!   on the roster then; the swap's `stream_value`). A player the engine doesn't price counts his
//!   stored average for each of those games. The list's `score` is that figure to one decimal; equal
//!   figures keep the backend's order.
//! - The day's swap (`SwapAsk`), as `suggest_transaction`: with no open seat the drop is the
//!   candidate worth the least, at his rest-of-season price per game when the engine prices him,
//!   else `weigh_drop`'s rule on the stored average; the pickup is the free agent expected to score
//!   the most over the nights one add buys, among those worth at least `ratio` of the drop tonight.
//!   With none priced and worth it, the first the list holds is offered when he is unpriced and his
//!   average is worth it.
//!
//! - A board's rest-of-season prices (`season_prices`): each roster player's expected points per
//!   game over his team's nights from the fantasy day on, the figure the Week grid shows beside him
//!   and the one a drop is weighed at. Asked with `days`, each player's expected points on each of
//!   them too (`nights`, step 7d): the stream lanes price a stream's nights on them and Dime a
//!   roster's day, where the backend's Python price reader answered before.
//!
//! A category league sends its categories in place of weights (step 7b): a night is priced at the
//! category value of the engine's line (`scoring::category_scoring`), the scale of the backend's
//! stored category value, so a player the engine doesn't price keeps that value beside the rest. A
//! points league that scores double-doubles prices them as the line's chance of one (`basketball::spread::tens`).
//!
//! In a league that limits a matchup's starts (`limit`), what a pickup is expected to score counts his starts
//! for what they add to your best use of those left (`limits::best_use`): with none left, nothing, or his bat
//! if he hits too. The swap weighs a pickup beside the staff that is left without the man it drops.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{PositionWeights, Sport};

use crate::limits::{best_use, start_on, starts_of, LimitAhead, Start};
use crate::price::{Night, Prices, Source};
use crate::scoring::{check_categories, scoring_for};
use crate::valuation::Category;
use crate::week::worth::his_own;
use crate::{round, Refused};

pub const BAD: &str = "STREAM_BAD_REQUEST";
/// The most free agents one list prices (the backend asks ESPN for at most 300).
pub const MAX_PLAYERS: usize = 500;
/// The most days a matchup spans (two-week playoff rounds, the merged All-Star week).
pub const MAX_DAYS: i64 = 31;
/// How far ahead a game is priced day by day (the backend's `live_price_service.REACH_DAYS`).
pub const REACH_DAYS: i64 = 21;
/// The most drop candidates a board has.
pub const MAX_DROPS: usize = 64;
/// The most days a board's players are priced on one by one: a matchup's (`MAX_DAYS` + 1).
pub const MAX_SEASON_DAYS: usize = MAX_DAYS as usize + 1;

/// What a streamer list is for: the rest of the week, or one day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StreamMode")]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Week,
    Daily,
}

/// A free agent as the backend reads him.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "StreamFreeAgent")]
pub struct FreeAgent {
    pub espn_id: i64,
    #[serde(default)]
    pub nba_id: Option<i64>,
    /// His team's game days left in the matchup, as day indexes from the matchup's first day (in football
    /// a day is a lineup week).
    pub game_days: Vec<i64>,
    /// Our stored average under the league's scoring; None when we have none.
    #[serde(default)]
    pub value: Option<f64>,
    /// ESPN lists him as a free agent (not on waivers): the swap may pick him up.
    #[serde(default)]
    pub free_agent: bool,
    #[serde(default)]
    pub default_position: Option<i64>,
}

/// A player the swap may drop, with what stands behind his board value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SwapDropIn")]
pub struct DropIn {
    pub espn_id: i64,
    #[serde(default)]
    pub nba_id: Option<i64>,
    pub name: String,
    /// His value on the board (the stored average).
    pub value: f64,
    /// Where that value comes from (`value_source`: "rolling", "baseline", ...); None = no value.
    #[serde(default)]
    pub source: Option<String>,
    /// His games in the board's window (absent: none).
    #[serde(default)]
    pub games: Option<i64>,
    /// His season projection on the board's scale.
    #[serde(default)]
    pub projected: Option<f64>,
    #[serde(default)]
    pub default_position: Option<i64>,
}

/// The board's side of the day's swap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SwapAsk {
    /// The roster has a seat for a pickup without a drop.
    pub open_seat: bool,
    /// Who may be dropped (idle today, unlocked, off IR and not headed there, not protected).
    pub drops: Vec<DropIn>,
    /// Every ESPN id on the roster.
    pub roster: Vec<i64>,
    /// ESPN's position limits (`rosterSettings.positionLimits`, those above 0), by default position.
    pub limits: BTreeMap<i64, i64>,
    /// The roster's players by default position.
    pub held: BTreeMap<i64, i64>,
    /// A pickup is worth the drop at this share of the drop's value.
    pub ratio: f64,
    /// The facts behind the drops were read (`games`, `projected`); without them the board's
    /// averages stand and no rest-of-season price is read.
    pub evidence: bool,
    /// A recent average on fewer games counts at the higher of itself and the projection.
    pub min_games: i64,
}

/// The free agents of a matchup, to price and put in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StreamRequest {
    pub mode: Mode,
    /// The matchup's first day: the game days count from it.
    pub start: NaiveDate,
    /// The fantasy day: prices run from it.
    pub today: NaiveDate,
    /// The day the list is for (`live_day` is his price on it).
    pub on_day: NaiveDate,
    /// A day's list: its day index (the next one counts on a back-to-back).
    #[serde(default)]
    pub target_day: Option<i64>,
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    /// A points league's weights (empty for a category league).
    pub weights: BTreeMap<String, f64>,
    /// Points per stat for one position only, in place of `weights`' own; empty in most leagues.
    #[serde(default)]
    pub position_weights: PositionWeights,
    /// A category league's categories.
    #[serde(default)]
    pub categories: Option<Vec<Category>>,
    pub players: Vec<FreeAgent>,
    #[serde(default)]
    pub swap: Option<SwapAsk>,
    /// Your limit on a stat in the matchup, in a league that has one: a pitching staff's starts.
    #[serde(default)]
    pub limit: Option<LimitAhead>,
    /// With a limit: the players whose starts it is kept for, yours.
    #[serde(default)]
    pub staff: Vec<StaffIn>,
}

/// One of your players, whose starts use up the league's limit.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StaffIn {
    pub nba_id: i64,
    /// His game of the fantasy day has begun: a start in it is among those used.
    #[serde(default)]
    pub begun: bool,
}

/// A free agent priced, in the list's order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Streamer {
    pub espn_id: i64,
    /// Priced by the engine (false: the stored average).
    pub projected: bool,
    /// Expected points on each of his game days, in `game_days`' order.
    pub live_values: Option<Vec<f64>>,
    pub live_week: Option<f64>,
    pub live_day: Option<f64>,
    /// What one pickup is expected to score, to one decimal: over the games he has left in a week's
    /// list, and that day (and the next on a back-to-back) in a day's. The list is in its order.
    pub score: f64,
}

/// What the dropped player was valued by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SwapBasis")]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    /// His rest-of-season price per game.
    Season,
    /// The season projection, not the board's average.
    Projection,
    /// The board's average.
    Average,
}

/// One pickup worth making today, and who makes room for him.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Swap {
    pub pickup: i64,
    /// None when a seat is open.
    pub drop: Option<i64>,
    pub drop_value: Option<f64>,
    pub drop_basis: Option<Basis>,
}

/// The free agents priced, best pickup first, and the day's swap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StreamAnswer {
    pub players: Vec<Streamer>,
    /// How many the engine priced.
    pub priced: usize,
    /// The day's swap, when asked; None: no swap today.
    pub swap: Option<Swap>,
}

/// A board's players, for their rest-of-season prices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SeasonRequest {
    /// The fantasy day: the season runs from it.
    pub today: NaiveDate,
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    /// A points league's weights (empty for a category league).
    pub weights: BTreeMap<String, f64>,
    /// Points per stat for one position only, in place of `weights`' own; empty in most leagues.
    #[serde(default)]
    pub position_weights: PositionWeights,
    /// A category league's categories.
    #[serde(default)]
    pub categories: Option<Vec<Category>>,
    /// NBA ids.
    pub players: Vec<i64>,
    /// Days to price each player on (`nights` in the answer), in order; none leaves the nights out.
    #[serde(default)]
    pub days: Vec<NaiveDate>,
}

/// One player's price over the rest of the season.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SeasonPrice {
    pub nba_id: i64,
    /// Expected points per game over his team's nights left; None: the engine doesn't price him.
    pub per_game: Option<f64>,
    /// With the request's `days`: his expected points on each. Left out when no days
    /// were asked or the engine doesn't price him.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nights: Option<Vec<Option<f64>>>,
    /// In a sport whose players take turns: what he is on each of `nights`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nights_as: Option<Vec<Option<NightAs>>>,
}

/// What a player is on a night, in a sport whose players take turns.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NightAs {
    /// The kind of player whose slots he is worth it in (`sport::slots::Slots::player_kind`): of baseball's, 0 for the
    /// hitters' and 1 for the pitchers'.
    pub kind: i64,
    /// The chance that he starts the game, for a pitcher who is there to start.
    pub starts: f64,
}

/// What each player is worth over the rest of the season.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SeasonAnswer {
    /// In the request's order.
    pub players: Vec<SeasonPrice>,
    /// How many the engine priced.
    pub priced: usize,
}

// ------------------------------------------------------------------ the check

pub fn check(req: &StreamRequest) -> Result<(), Refused> {
    let bad = |m: String| Err(Refused::new(BAD, m));
    if req.players.len() > MAX_PLAYERS {
        return bad(format!("at most {MAX_PLAYERS} free agents"));
    }
    if req.weights.values().any(|w| !w.is_finite()) {
        return bad("every weight is a number".into());
    }
    check_categories(req.categories.as_deref().unwrap_or_default(), BAD)?;
    let span = req.sport.periods_between(req.start, req.on_day);
    if !(0..=MAX_DAYS).contains(&span) {
        return bad(format!("the list's day is 0 to {MAX_DAYS} days into the matchup"));
    }
    match (req.mode, req.target_day) {
        (Mode::Daily, Some(t)) if t == span => {}
        (Mode::Daily, _) => return bad("a day's list names its day, the one it is for".into()),
        (Mode::Week, Some(_)) => return bad("a week's list names no day".into()),
        (Mode::Week, None) => {}
    }
    if let Some(ahead) = &req.limit {
        ahead.limit.check(BAD)?;
    }
    if req.staff.len() > MAX_DROPS {
        return bad(format!("at most {MAX_DROPS} players of yours"));
    }
    let mut seen = BTreeSet::new();
    for p in &req.players {
        if !seen.insert(p.espn_id) {
            return bad(format!("free agent {} is listed twice", p.espn_id));
        }
        if p.value.is_some_and(|v| !v.is_finite()) {
            return bad(format!("free agent {}'s value is not a number", p.espn_id));
        }
        if p.game_days.iter().any(|d| !(0..=MAX_DAYS).contains(d)) || p.game_days.windows(2).any(|w| w[0] >= w[1]) {
            return bad(format!("free agent {}'s game days are 0 to {MAX_DAYS}, in order", p.espn_id));
        }
    }
    if let Some(s) = &req.swap {
        if req.mode != Mode::Daily {
            return bad("the swap is a day's".into());
        }
        if !(s.ratio.is_finite() && s.ratio > 0.0) || s.drops.len() > MAX_DROPS || s.roster.len() > MAX_DROPS {
            return bad(format!("a ratio above 0 and at most {MAX_DROPS} drops and roster players"));
        }
        let mut ids = BTreeSet::new();
        for d in &s.drops {
            if !ids.insert(d.espn_id) || !d.value.is_finite() || d.projected.is_some_and(|v| !v.is_finite()) {
                return bad(format!("drop {} is listed twice or its values are not numbers", d.espn_id));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ prices

/// His expected points on each of his game days, or None when the engine doesn't price every one.
fn nights(p: &FreeAgent, req: &StreamRequest, prices: &Prices) -> Option<Vec<f64>> {
    game_day_prices(req.sport, p.nba_id, &p.game_days, req.start, req.today, false, prices)
}

/// A player's expected points on each of his game days (indexes from the matchup's `start`): his
/// line under the weights times the chance he plays, to 2 decimals. None unless the engine prices
/// every one: each a night of his team's, from `today` to `REACH_DAYS` on (the backend's
/// `live_prices` rule). A day that isn't his after all (another man starts) is 0, and so is one he
/// would cost points on, unless today's game is `under_way`: his slot is locked, so it is what it is. The
/// matchup's what-if prices its players the same way.
pub(crate) fn game_day_prices(
    sport: Sport,
    nba_id: Option<i64>,
    game_days: &[i64],
    start: NaiveDate,
    today: NaiveDate,
    under_way: bool,
    prices: &Prices,
) -> Option<Vec<f64>> {
    if game_days.is_empty() {
        return None;
    }
    let x = prices.player(nba_id)?;
    let nights = prices.source.team_nights(x.team.as_deref()?);
    // checked: a date past the calendar's end prices nothing rather than panic
    let reach = today.checked_add_signed(Duration::days(REACH_DAYS))?;
    let mut out = Vec::with_capacity(game_days.len());
    let now = sport.periods_between(start, today);
    for &d in game_days {
        let day = sport.period_after(start, d)?;
        if d < now || day > reach || nights.binary_search(&day).is_err() {
            return None;
        }
        // a day with no game of his adds nothing, and so does one that would cost points: he sits it
        let adds = |n: Night| if under_way && d == now { n.expected() } else { n.worth() };
        let v = round((x.on)(day).night().map_or(0.0, adds), 2);
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

/// His rest-of-season price: expected points per game over every night his team has left from the
/// fantasy day (the backend's `LivePrice.season.per_game`); None when the engine doesn't price him.
/// Per game of his team's, so a starting pitcher and a hitter compare as what a roster spot brings in.
fn season(nba_id: Option<i64>, today: NaiveDate, prices: &Prices) -> Option<f64> {
    let x = prices.player(nba_id)?;
    let left: Vec<NaiveDate> =
        prices.source.team_nights(x.team.as_deref()?).iter().copied().filter(|&d| d >= today).collect();
    if left.is_empty() {
        return None;
    }
    let value: f64 = left.iter().map(|&d| (x.on)(d).night().map_or(0.0, |n| n.worth())).sum();
    let per_game = round(round(value.max(0.0), 2) / left.len() as f64, 2);
    per_game.is_finite().then_some(per_game)
}

/// A total order on finite figures, high first.
fn high_first(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

/// Your starts still to come under the league's limit, and what their best use adds.
struct Staff<'a> {
    ahead: &'a LimitAhead,
    /// Each with whose it is.
    starts: Vec<(i64, Start)>,
    value: f64,
}

impl<'a> Staff<'a> {
    fn of(req: &'a StreamRequest, prices: &Prices) -> Option<Staff<'a>> {
        let ahead = req.limit.as_ref()?;
        let from = |p: &StaffIn| if p.begun { req.today.succ_opt() } else { Some(req.today) };
        let his = |p: &StaffIn| {
            let starts = starts_of(prices, Some(p.nba_id), &ahead.limit.stat, from(p)?, ahead.last_day);
            let id = p.nba_id;
            Some(starts.into_iter().map(move |(_, start)| (id, start)))
        };
        Some(Staff::with(req.staff.iter().filter_map(his).flatten().collect(), ahead, req.today))
    }

    fn with(starts: Vec<(i64, Start)>, ahead: &'a LimitAhead, today: NaiveDate) -> Staff<'a> {
        let all: Vec<Start> = starts.iter().map(|(_, start)| *start).collect();
        Staff { value: best_use(&all, &ahead.limit, today).value, ahead, starts }
    }

    /// Your staff once a player is dropped; None when he has no start to come.
    fn without(&self, nba_id: i64, today: NaiveDate) -> Option<Staff<'a>> {
        let left: Vec<(i64, Start)> = self.starts.iter().copied().filter(|(id, _)| *id != nba_id).collect();
        (left.len() < self.starts.len()).then(|| Staff::with(left, self.ahead, today))
    }

    /// What a pickup's starts on some of his game days add to yours, less what they are worth without a
    /// limit: 0, or below it. The limit isn't on a day past the matchup's end.
    fn less(
        &self,
        p: &FreeAgent,
        on: impl Fn(i64) -> bool,
        values: &[f64],
        req: &StreamRequest,
        prices: &Prices,
    ) -> f64 {
        let Some((id, x)) = p.nba_id.zip(prices.player(p.nba_id)) else { return 0.0 };
        let start = |(&d, &value): (&i64, &f64)| {
            let day = req.sport.period_after(req.start, d).filter(|&day| on(d) && day <= self.ahead.last_day)?;
            let nights = (x.on)(day);
            let (kind, _) = nights.best().filter(|(_, night)| night.value >= 0.0)?;
            let start = start_on(prices, id, &self.ahead.limit.stat, day, &nights, kind)?;
            Some(Start { day, value: start.gain(value), chance: start.part.chance, fixed: false })
        };
        let his: Vec<Start> = p.game_days.iter().zip(values).filter_map(start).collect();
        if his.is_empty() {
            return 0.0;
        }
        let alone = crate::sum(his.iter().map(|s| s.value));
        let with: Vec<Start> = self.starts.iter().map(|(_, start)| *start).chain(his).collect();
        best_use(&with, &self.ahead.limit, req.today).value - self.value - alone
    }
}

struct Priced<'a> {
    fa: &'a FreeAgent,
    out: Streamer,
    key: f64,
}

fn priced<'a>(p: &'a FreeAgent, req: &StreamRequest, prices: Option<&Prices>, staff: Option<&Staff>) -> Priced<'a> {
    let values = prices.and_then(|s| nights(p, req, s));
    let on_day = req.sport.periods_between(req.start, req.on_day);
    let (live_week, live_day) = match &values {
        Some(v) => {
            let by_day: BTreeMap<i64, f64> = p.game_days.iter().copied().zip(v.iter().copied()).collect();
            (Some(round(crate::sum(v.iter().copied()), 2)), by_day.get(&on_day).copied())
        }
        None => (None, None),
    };
    let avg = p.value.unwrap_or(0.0);
    let plays = |d: i64| p.game_days.contains(&d);
    let key = match (req.mode, &values) {
        (Mode::Week, Some(_)) => live_week.unwrap_or(0.0),
        (Mode::Week, None) => avg * p.game_days.len() as f64,
        (Mode::Daily, _) => {
            let t = req.target_day.unwrap_or(on_day);
            match stream_value(p, values.as_deref(), live_day, Some(t)) {
                Some(v) => v,
                None => avg + if plays(t + 1) { avg } else { 0.0 },
            }
        }
    };
    // under a limit his starts are worth what they add to yours
    let key = match (staff, prices, &values) {
        (Some(staff), Some(prices), Some(values)) => {
            let bought = |d: i64| match req.target_day {
                Some(t) => d == t || d == t + 1,
                None => true,
            };
            (key + staff.less(p, bought, values, req, prices)).max(0.0)
        }
        _ => key,
    };
    Priced {
        fa: p,
        out: Streamer {
            espn_id: p.espn_id,
            projected: values.is_some(),
            live_values: values.clone(),
            live_week,
            live_day,
            score: round(key, 1),
        },
        key,
    }
}

/// What one pickup on `day` is expected to score: that night, and the next too on a back-to-back
/// (the backend's `stream_value`); None when the engine doesn't price him that night.
fn stream_value(p: &FreeAgent, values: Option<&[f64]>, live_day: Option<f64>, day: Option<i64>) -> Option<f64> {
    let tonight = live_day?;
    let (Some(day), Some(values)) = (day, values) else { return Some(tonight) };
    if values.len() != p.game_days.len() {
        return Some(tonight);
    }
    let next = p.game_days.iter().position(|&d| d == day + 1).map_or(0.0, |i| values[i]);
    Some(tonight + next)
}

/// What a pickup tonight is weighed at: his price tonight (no more than the pickup is worth, under a limit),
/// else his stored average.
fn pickup_value(p: &Priced) -> Option<f64> {
    p.out.live_day.map(|v| v.min(p.key)).or(p.fa.value)
}

// ------------------------------------------------------------------ the swap

/// What a drop candidate is weighed at (the backend's `weigh_drop`); None = unknown, never the drop.
fn weigh_drop(d: &DropIn, season: Option<f64>, ask: &SwapAsk) -> Option<(f64, Basis)> {
    if ask.evidence {
        if let Some(s) = season {
            return Some((s, Basis::Season));
        }
    }
    if d.source.as_deref() == Some("baseline") {
        return Some((d.value, Basis::Average));
    }
    if d.source.is_some() && (!ask.evidence || d.games.unwrap_or(0) >= ask.min_games) {
        return Some((d.value, Basis::Average));
    }
    let prior = if ask.evidence { d.projected } else { None }?;
    if d.source.is_some() && d.value >= prior {
        return Some((d.value, Basis::Average));
    }
    Some((prior, Basis::Projection))
}

fn swap(
    list: &[Priced],
    req: &StreamRequest,
    ask: &SwapAsk,
    prices: Option<&Prices>,
    staff: Option<&Staff>,
) -> Option<Swap> {
    let mut drop: Option<(&DropIn, f64, Basis)> = None;
    if !ask.open_seat {
        let mut valued: Vec<(&DropIn, f64, Basis)> = ask
            .drops
            .iter()
            .filter_map(|d| {
                let s = prices.and_then(|s| season(d.nba_id, req.today, s));
                weigh_drop(d, s, ask).map(|(v, b)| (d, v, b))
            })
            .collect();
        valued.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal).then_with(|| a.0.name.cmp(&b.0.name)));
        drop = Some(*valued.first()?);
    }
    // the starts of the man who goes are a pickup's to make
    let dropped = drop.and_then(|(d, _, _)| d.nba_id);
    let left = staff.zip(dropped).and_then(|(staff, id)| staff.without(id, req.today));
    let again = left.map(|staff| listed(req, prices, Some(&staff)));
    let list = again.as_deref().unwrap_or(list);
    let roster: BTreeSet<i64> = ask.roster.iter().copied().collect();
    let capped = |p: &Priced| -> bool {
        let Some(pos) = p.fa.default_position else { return false };
        let Some(&limit) = ask.limits.get(&pos) else { return false };
        let freed = i64::from(drop.is_some_and(|(d, _, _)| d.default_position == Some(pos)));
        ask.held.get(&pos).copied().unwrap_or(0) - freed >= limit
    };
    let eligible: Vec<&Priced> = list
        .iter()
        .filter(|p| p.fa.free_agent && pickup_value(p).is_some() && !roster.contains(&p.fa.espn_id) && !capped(p))
        .collect();
    let first = *eligible.first()?;
    let floor = drop.map(|(_, v, _)| v * ask.ratio);
    let worth = |p: &Priced| floor.is_none_or(|f| pickup_value(p).is_some_and(|v| v >= f));
    let mut best: Option<&Priced> = None;
    for p in eligible.iter().copied().filter(|p| p.out.live_day.is_some()) {
        if worth(p) && best.is_none_or(|b| p.key > b.key) {
            best = Some(p);
        }
    }
    let pickup = match best {
        Some(p) => p,
        None if first.out.live_day.is_none() && worth(first) => first,
        None => return None,
    };
    Some(Swap {
        pickup: pickup.fa.espn_id,
        drop: drop.map(|(d, _, _)| d.espn_id),
        drop_value: drop.map(|(_, v, _)| v),
        drop_basis: drop.map(|(_, _, b)| b),
    })
}

// ------------------------------------------------------------------ the answer

/// Every free agent priced, the best first.
fn listed<'a>(req: &'a StreamRequest, prices: Option<&Prices>, staff: Option<&Staff>) -> Vec<Priced<'a>> {
    let mut list: Vec<Priced> = req.players.iter().map(|p| priced(p, req, prices, staff)).collect();
    // stable: equal figures keep the backend's order
    list.sort_by(|a, b| high_first(a.key, b.key));
    list
}

/// The list priced and ordered, and the day's swap when asked (see the module docstring). Without
/// the engine (`source` None) every player keeps his stored average.
pub fn answer(req: &StreamRequest, source: Option<&dyn Source>) -> Result<StreamAnswer, Refused> {
    check(req)?;
    let w = scoring_for(req.sport, &req.weights, &req.position_weights, req.categories.as_deref(), source, BAD)?;
    let prices = source.map(|s| Prices::under(s, &w));
    let prices = prices.as_ref();
    let staff = prices.and_then(|s| Staff::of(req, s));
    let list = listed(req, prices, staff.as_ref());
    let swap = req.swap.as_ref().and_then(|ask| swap(&list, req, ask, prices, staff.as_ref()));
    let priced = list.iter().filter(|p| p.out.projected).count();
    Ok(StreamAnswer { players: list.into_iter().map(|p| p.out).collect(), priced, swap })
}

/// His expected points on each of `days` (the backend's `LivePrice.on` before step 7d): his line
/// under the weights times the chance he plays, to 2 decimals, as `game_day_prices` prices a game.
/// A day is None when no game of it is his, or it is before `today` or past `REACH_DAYS` from it. Below
/// 0 on a day he would cost points, so that nobody starts him.
/// None when the engine doesn't price him. Each with what he is on it.
fn nights_on(nba_id: i64, req: &SeasonRequest, prices: &Prices) -> Option<Vec<Option<(f64, NightAs)>>> {
    let x = prices.player(Some(nba_id))?;
    let nights = prices.source.team_nights(x.team.as_deref()?);
    // checked: a date past the calendar's end prices nothing rather than panic
    let reach = req.today.checked_add_signed(Duration::days(REACH_DAYS));
    let on = |&day: &NaiveDate| {
        if day < req.today || reach.is_none_or(|r| day > r) || nights.binary_search(&day).is_err() {
            return None;
        }
        let his = his_own((x.on)(day), req.sport);
        let (kind, night) = his.best()?;
        let start = req.sport.turn_stat().and_then(|stat| start_on(prices, nba_id, stat, day, &his, kind));
        let v = round(night.expected(), 2);
        let starts = round(start.filter(|s| s.part.mostly()).map_or(0.0, |s| s.part.chance), 3);
        v.is_finite().then_some((v, NightAs { kind: kind as i64, starts }))
    };
    Some(req.days.iter().map(on).collect())
}

/// Each board player's rest-of-season price (see the module docstring); none without an engine.
pub fn season_prices(req: &SeasonRequest, source: Option<&dyn Source>) -> Result<SeasonAnswer, Refused> {
    let bad = |m: String| Err(Refused::new(BAD, m));
    if req.players.len() > MAX_PLAYERS {
        return bad(format!("at most {MAX_PLAYERS} players"));
    }
    if req.weights.values().any(|w| !w.is_finite()) {
        return bad("every weight is a number".into());
    }
    check_categories(req.categories.as_deref().unwrap_or_default(), BAD)?;
    let mut seen = BTreeSet::new();
    if let Some(id) = req.players.iter().find(|&&id| !seen.insert(id)) {
        return bad(format!("player {id} is listed twice"));
    }
    if req.days.len() > MAX_SEASON_DAYS || req.days.windows(2).any(|d| d[0] >= d[1]) {
        return bad(format!("at most {MAX_SEASON_DAYS} days, in order, each once"));
    }
    let w = scoring_for(req.sport, &req.weights, &req.position_weights, req.categories.as_deref(), source, BAD)?;
    let prices = source.map(|s| Prices::under(s, &w));
    let prices = prices.as_ref();
    let players: Vec<SeasonPrice> = req
        .players
        .iter()
        .map(|&id| {
            let per_game = prices.and_then(|s| season(Some(id), req.today, s));
            // only a priced player's: one with no night left this season is unpriced, nights too
            let nights = match prices {
                Some(s) if per_game.is_some() && !req.days.is_empty() => nights_on(id, req, s),
                _ => None,
            };
            let turns = nights.as_ref().filter(|_| req.sport.turn_stat().is_some());
            SeasonPrice {
                nba_id: id,
                per_game,
                nights_as: turns.map(|nights| nights.iter().map(|n| n.map(|(_, his)| his)).collect()),
                nights: nights.map(|nights| nights.iter().map(|n| n.map(|(v, _)| v)).collect()),
            }
        })
        .collect();
    let priced = players.iter().filter(|p| p.per_game.is_some()).count();
    Ok(SeasonAnswer { players, priced })
}
