//! The matchup's what-if and its win chance, priced by the engine ("Facts in Python, processing in
//! Rust", step 4c): the backend's `services/matchup_projection.py` (`apply_moves`, `games_counted`,
//! `points_projection`) and `services/matchup_odds.points_chance`, for a points league, with every
//! game priced by the engine.
//!
//! The backend reads the matchup from the provider (the scores so far, both rosters, who counts:
//! off IR and not injured), each player's game days left from its calendar, and our stored average.
//! It keeps every rule that is a fact or a choice: the moves Dime asked for, the day each counts
//! from, the drop the rule picks, the protected players and the words for a refused move. This
//! module:
//!
//! - applies the moves in day order to one roster, as `apply_moves`: a drop names a player on the
//!   roster at that point (there from the start or added by an earlier move), an add is not on it;
//!   each move's games change hands from its day to the matchup's end;
//! - prices every player's games: each game day at the engine's expected points (his line under the
//!   league's weights times the chance he plays, to 2 decimals) when the engine prices every one of
//!   them (the streamer list's rule, `stream::game_day_prices`); otherwise his stored average for
//!   each game, as the backend does;
//! - projects each side's final as `points_projection`: the score so far plus every counting
//!   player's games, yours before and after the moves, the opponent's as its roster stands;
//! - the chance the matchup is won before and after (`points_chance` over `odds::win_chance`).
//!
//! A game in progress on the fantasy day (step 7d) counts for the share of it still to play
//! (`SidePlayer::tonight_left`, off the game's period and clock): its points so far are in the score
//! already. The Home desk's chance reads a live score this way during a game night, where the backend
//! guessed it from the matchup read's own projections before.
//!
//! Without the engine every player counts his stored average, so the figures are the backend's own,
//! to the cent.
//!
//! **A category league** (step 7b) sends its categories, each side's totals so far (`base`) and each
//! player's stored line per game. Every counting player's games add to his side's totals: each game
//! day the engine prices is his line that night times the chance he plays it (a double-double and a
//! triple-double as the line's chance of one, `basketball::spread::tens`); a player it doesn't price on every
//! game day adds his stored line for each game, and one without a line adds nothing, as the
//! backend's `category_projection`. The answer's `categories` holds each side's projected totals,
//! yours before and after the moves, and the records; the win chance is the categories' races
//! (`categories::chance`). The points figures are then category value (`scoring::category_scoring`),
//! the scale the streamer list orders by.
//!
//! **A league with a limit** on a stat (baseball's starts: `limit`) counts only the starts each side's best
//! use of what it has left keeps (`limits::best_use`), before the moves and after them, so a pitcher added to
//! a staff with no start left adds nothing. A category league with a minimum (its innings: `minimum`) takes
//! the categories it names from a side projected to end short of it, and the win chance goes by how likely
//! each side is to.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{Noise, PositionWeights, Sport};

use crate::categories::{self, Base, Forfeits, Record};
use crate::limits::{best_use, part_on, Limit, Minimum, Part, Start};
use crate::odds::win_chance;
use crate::price::{Prices, Source};
use crate::scoring::{check_categories, scoring_for};
use crate::stream::{game_day_prices, REACH_DAYS};
use crate::valuation::Category;
use crate::{round, Refused};

pub const BAD: &str = "MATCHUP_BAD_REQUEST";
/// The most players a side holds (ESPN's largest rosters, with IR).
pub const MAX_PLAYERS: usize = 64;
/// The most moves (and players added) one what-if carries.
pub const MAX_MOVES: usize = 32;
/// The most categories a league scores (ESPN and Yahoo allow about 20).
pub const MAX_CATEGORIES: usize = 32;
/// The most days a matchup spans (two-week playoff rounds, the merged All-Star week).
pub const MAX_DAYS: i64 = 31;

fn yes() -> bool {
    true
}

/// A player as the projection sees him.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SidePlayer {
    /// NBA id; None when the provider's player is unmapped (never priced, never moved).
    #[serde(default)]
    pub player_id: Option<i64>,
    pub name: String,
    /// Our stored average per game under the league's scoring.
    pub value: f64,
    /// The matchup days (0-based from `start`, each a week in football), today on, that his team plays.
    pub game_days: Vec<i64>,
    /// Off IR and not injured: counts toward the projection.
    #[serde(default = "yes")]
    pub counts: bool,
    /// A category league: our stored line per game (stat key -> per game), what each of his games
    /// adds when the engine doesn't price them. None adds nothing. With a `limit` it says in any league how
    /// much of the limited stat they use.
    #[serde(default)]
    pub line: Option<BTreeMap<String, f64>>,
    /// His game on the fantasy day is in progress: the share of it still to play (0 to 1). That game
    /// counts for this share of it (what he has scored so far is in the score). None: it counts in
    /// full.
    #[serde(default)]
    pub tonight_left: Option<f64>,
}

/// One roster move: from `day` on, `add` (one of the request's `adds`) is on the roster and `drop`
/// is off it. Either may be absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "WhatifMoveIn")]
pub struct MoveIn {
    pub day: i64,
    #[serde(default)]
    pub add: Option<i64>,
    #[serde(default)]
    pub drop: Option<i64>,
}

/// A matchup under way, and the roster moves to try on it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchupRequest {
    /// The matchup's first day: game days and move days count from it.
    pub start: NaiveDate,
    /// The fantasy day: prices run from it.
    pub today: NaiveDate,
    /// The matchup's last day, as a day index.
    pub last_day: i64,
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
    /// A category league: each side's totals so far, yours and the opponent's.
    #[serde(default)]
    pub base: Option<[Base; 2]>,
    /// The scores so far: yours, the opponent's.
    pub current: [f64; 2],
    pub you: Vec<SidePlayer>,
    pub opponent: Vec<SidePlayer>,
    /// The players the moves add, by NBA id.
    #[serde(default)]
    pub adds: Vec<SidePlayer>,
    #[serde(default)]
    pub moves: Vec<MoveIn>,
    /// Each side's limit on a stat, yours and the opponent's, in a league that has one: a pitching staff's
    /// starts.
    #[serde(default)]
    pub limit: Option<[Limit; 2]>,
    /// A category league's least of a stat, where it has one: its innings.
    #[serde(default)]
    pub minimum: Option<Minimum>,
}

/// A move as applied: who came in and went out, the games that changed hands and what they are
/// expected to score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "WhatifMove")]
pub struct Applied {
    pub day: i64,
    pub add: Option<i64>,
    /// The games the add counts for (0 when he does not count).
    pub add_games: i64,
    pub add_points: f64,
    pub drop: Option<i64>,
    /// The games the drop stops counting for.
    pub drop_games: i64,
    /// What those games were expected to score for you (0 when he does not count: off the
    /// projection already, so dropping him takes nothing from it).
    pub drop_points: f64,
}

/// Your side's projected final, before and after the moves.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "YourFinal")]
pub struct Yours {
    pub before: f64,
    pub after: f64,
}

/// The chance the matchup is won; None with nothing scored or projected yet.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "WinChance")]
pub struct Chance {
    pub before: Option<f64>,
    pub after: Option<f64>,
}

/// Both sides' projected finals and the chance of winning, with and without the moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchupAnswer {
    pub you: Yours,
    /// The opponent's projected final.
    pub opponent: f64,
    pub win_chance: Chance,
    /// In day order, as applied.
    pub moves: Vec<Applied>,
    /// How many players (both sides and the adds) the engine priced.
    pub priced: usize,
    pub players: usize,
    /// A category league's totals and records; None in a points league.
    pub categories: Option<CategoryFigures>,
    /// What each side is projected to use of the limited stat, when the request has a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<CategoryRow>,
    /// What each side is projected to end with of the stat it needs the least of, when the request has a
    /// minimum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<CategoryRow>,
}

/// One category's projected totals: yours before and after the moves, the opponent's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CategoryRow {
    pub key: String,
    pub you_before: f64,
    pub you_after: f64,
    pub opponent: f64,
}

/// A category league's projected totals and records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CategoryFigures {
    /// In the request's order.
    pub rows: Vec<CategoryRow>,
    /// Your record against the opponent's projected totals, before and after the moves.
    pub before: Record,
    pub after: Record,
}

// ------------------------------------------------------------------ the check

pub fn check(req: &MatchupRequest) -> Result<(), Refused> {
    let bad = |m: String| Err(Refused::new(BAD, m));
    if !(0..=MAX_DAYS).contains(&req.last_day) {
        return bad(format!("the matchup's last day is 0 to {MAX_DAYS}"));
    }
    let today = req.sport.periods_between(req.start, req.today);
    if !(0..=MAX_DAYS).contains(&today) {
        return bad(format!("today is 0 to {MAX_DAYS} days into the matchup"));
    }
    // every date the what-if reaches (a game day, the engine's reach from today) is a date
    let last = req.sport.period_after(req.start, MAX_DAYS);
    if last.and_then(|day| day.checked_add_signed(Duration::days(REACH_DAYS))).is_none() {
        return bad("the matchup's dates are past the last date there is".into());
    }
    if req.weights.values().any(|w| !w.is_finite()) || req.current.iter().any(|c| !c.is_finite()) {
        return bad("every weight and score is a number".into());
    }
    if let Some(cats) = &req.categories {
        check_categories(cats, BAD)?;
        if cats.len() > MAX_CATEGORIES {
            return bad(format!("at most {MAX_CATEGORIES} categories"));
        }
        let Some(base) = &req.base else {
            return bad("a category matchup needs each side's totals so far".into());
        };
        let numbers = base.iter().flat_map(|b| b.totals.values().chain(b.raw.iter().flat_map(|r| r.values())));
        if numbers.into_iter().any(|x| !x.is_finite()) {
            return bad("every total so far is a number".into());
        }
    }
    if let Some([yours, theirs]) = &req.limit {
        yours.check(BAD)?;
        theirs.check(BAD)?;
        if yours.stat != theirs.stat {
            return bad("both sides' limits are on the same stat".into());
        }
    }
    if let Some(minimum) = &req.minimum {
        minimum.check(BAD)?;
        let scored = |key: &String| req.categories.iter().flatten().any(|c| c.key == *key);
        if !minimum.loses.iter().all(scored) {
            return bad("a side short of the minimum loses categories the league scores".into());
        }
    }
    if req.you.len() > MAX_PLAYERS || req.opponent.len() > MAX_PLAYERS {
        return bad(format!("at most {MAX_PLAYERS} players a side"));
    }
    if req.adds.len() > MAX_MOVES || req.moves.len() > MAX_MOVES {
        return bad(format!("at most {MAX_MOVES} moves and adds"));
    }
    for (side, players) in [("your", &req.you), ("the opponent's", &req.opponent), ("the added", &req.adds)] {
        let mut ids = BTreeSet::new();
        for p in players.iter() {
            if p.player_id.is_some_and(|id| !ids.insert(id)) {
                return bad(format!("{} is listed twice among {side} players", p.name));
            }
            if !p.value.is_finite() || p.line.iter().flat_map(|l| l.values()).any(|x| !x.is_finite()) {
                return bad(format!("{}'s value is not a number", p.name));
            }
            if p.tonight_left.is_some_and(|x| !(0.0..=1.0).contains(&x)) {
                return bad(format!("{}'s share of tonight's game left is 0 to 1", p.name));
            }
            // the game days left: from today (a game already played is in the score so far)
            if p.game_days.iter().any(|d| !(today..=MAX_DAYS).contains(d))
                || p.game_days.windows(2).any(|w| w[0] >= w[1])
            {
                return bad(format!("{}'s game days are today ({today}) to {MAX_DAYS}, in order", p.name));
            }
        }
    }
    if req.adds.iter().any(|p| p.player_id.is_none()) {
        return bad("every added player has an NBA id".into());
    }
    // one player counts for one side
    if let Some(p) = req.adds.iter().find(|a| req.opponent.iter().any(|o| o.player_id == a.player_id)) {
        return bad(format!("{} is on the opponent's roster, so he can't count for both sides", p.name));
    }
    for m in &req.moves {
        if !(0..=req.last_day).contains(&m.day) {
            return bad(format!("a move's day is 0 to {}", req.last_day));
        }
        if m.add.is_some_and(|id| !req.adds.iter().any(|p| p.player_id == Some(id))) {
            return bad(format!("player {} is added but not among the adds", m.add.unwrap_or_default()));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ the moves

/// Who a holding is: a player of your roster, or one of the adds (the same add twice is one player,
/// as the backend holds one object per added id).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    Roster(usize),
    Add(usize),
}

struct Holding {
    who: Who,
    /// None: on the roster from today.
    start: Option<i64>,
    /// None: still on the roster at the matchup's end.
    end: Option<i64>,
}

/// A player and his priced game days (None: his stored average for each game), and in a category
/// league what each of them adds (None: his stored line for each game). `share` is how much of each
/// game day is still to play: 1, but a game in progress on the fantasy day (`tonight_left`).
struct Priced<'a> {
    player: &'a SidePlayer,
    nights: Option<Vec<f64>>,
    lines: Option<Vec<BTreeMap<String, f64>>>,
    share: Vec<f64>,
    /// With a limit: what of each game day is a start (empty without one).
    starts: Vec<Part>,
}

/// One of a player's game days, by its place in `game_days`, and how much of it counts.
type Counted = (usize, f64);

/// A player on a side, and the game days he is on it.
type Held<'a> = (&'a Priced<'a>, Vec<Counted>);

impl Priced<'_> {
    /// His game days within `[from, until)`.
    fn days(&self, from: Option<i64>, until: Option<i64>) -> Vec<Counted> {
        let p = self.player;
        (0..p.game_days.len())
            .filter(|&i| from.is_none_or(|f| p.game_days[i] >= f) && until.is_none_or(|u| p.game_days[i] < u))
            .map(|i| (i, self.share[i]))
            .collect()
    }

    /// The games those game days still hold: one each, a game in progress its share left.
    fn games(&self, days: &[Counted]) -> f64 {
        days.iter().map(|(_, share)| share).sum()
    }

    /// What a game day is expected to score, the whole of it.
    fn night(&self, i: usize) -> f64 {
        self.nights.as_ref().map_or(self.player.value, |n| n[i])
    }

    /// What those game days are expected to score: the engine's nights, or his stored average for
    /// each (one product, as the backend's `value * games`), each at its share still to play.
    fn points(&self, days: &[Counted]) -> f64 {
        match &self.nights {
            Some(n) => pyfloat::sum(days.iter().map(|&(i, share)| n[i] * share)),
            None => self.player.value * self.games(days),
        }
    }

    /// What those game days add to his side's totals (stat key -> count): the engine's nights, or
    /// his stored line for each.
    fn adds(&self, days: &[Counted], into: &mut BTreeMap<String, f64>) {
        match (&self.lines, &self.player.line) {
            (Some(lines), _) => {
                for &(i, share) in days {
                    for (k, v) in &lines[i] {
                        *into.entry(k.clone()).or_default() += v * share;
                    }
                }
            }
            (None, Some(line)) => {
                let games = self.games(days);
                for (k, v) in line {
                    *into.entry(k.clone()).or_default() += v * games;
                }
            }
            (None, None) => {}
        }
    }
}

/// What each of his game days adds in a category league: the night's line times the chance he
/// plays it, a double-double and a triple-double as its chance of one. A stat the engine's line
/// doesn't carry (offensive rebounds, fouls, minutes) is his stored line's, times the same chance, so
/// a category on it keeps counting once the engine prices him. A day with no game of his adds nothing, nor
/// does one that would cost his side, unless he is playing it already. None unless the engine prices every
/// game day (`nights`, the points rule).
fn game_day_lines(p: &SidePlayer, req: &MatchupRequest, prices: &Prices) -> Option<Vec<BTreeMap<String, f64>>> {
    let id = p.player_id?;
    let x = prices.player(p.player_id)?;
    p.game_days
        .iter()
        .map(|&d| {
            let day = req.sport.period_after(req.start, d)?;
            let under_way = day == req.today && p.tonight_left.is_some();
            let Some((kind, _)) = (x.on)(day).best().filter(|(_, night)| night.value >= 0.0 || under_way) else {
                return Some(BTreeMap::new());
            };
            let night = prices.source.line_on(id, day, kind)?;
            let mut out: BTreeMap<String, f64> =
                night.line.iter().map(|(k, v)| (k.to_string(), v * night.chance)).collect();
            for (k, v) in p.line.iter().flatten() {
                out.entry(k.clone()).or_insert(v * night.chance);
            }
            out.values().all(|v| v.is_finite()).then_some(out)
        })
        .collect()
}

fn price<'a>(p: &'a SidePlayer, req: &MatchupRequest, prices: Option<&Prices>) -> Priced<'a> {
    let under_way = p.tonight_left.is_some();
    let nights =
        prices.and_then(|s| game_day_prices(req.sport, p.player_id, &p.game_days, req.start, req.today, under_way, s));
    let lines = match (prices, &nights, &req.categories) {
        (Some(s), Some(_), Some(_)) => game_day_lines(p, req, s),
        _ => None,
    };
    let today = req.sport.periods_between(req.start, req.today);
    let share = p.game_days.iter().map(|&d| if d == today { p.tonight_left.unwrap_or(1.0) } else { 1.0 }).collect();
    let starts = match &req.limit {
        Some([limit, _]) => {
            let on = |d: i64| match (prices.filter(|_| nights.is_some()), p.player_id) {
                (Some(s), Some(id)) => {
                    let day = req.sport.period_after(req.start, d)?;
                    // one who would cost points sits, and makes no start
                    let sits = |value: f64| value < 0.0 && !(day == req.today && under_way);
                    let (kind, _) = (s.player(p.player_id)?.on)(day).best().filter(|(_, n)| !sits(n.value))?;
                    Some(part_on(s, id, &limit.stat, day, kind))
                }
                _ => Some(Part::of(p.line.as_ref()?.get(&limit.stat).copied(), 1.0)),
            };
            p.game_days.iter().map(|&d| on(d).unwrap_or_default()).collect()
        }
        None => Vec::new(),
    };
    Priced { player: p, nights, lines, share, starts }
}

/// Leaves of a side's starts those that its best use of the limit keeps, and says how many it ends with. One
/// on the mound now is among today's already: the rest of it counts when today does.
fn keep_to(limit: &Limit, side: &mut [Held], req: &MatchupRequest) -> f64 {
    let (mut starts, mut whose) = (Vec::new(), Vec::new());
    for (n, (p, days)) in side.iter_mut().enumerate().filter(|(_, (p, _))| p.player.counts) {
        for (at, (i, share)) in days.iter_mut().enumerate().filter(|(_, (i, _))| p.starts[*i].is_start()) {
            let part = p.starts[*i];
            let day = req.sport.period_after(req.start, p.player.game_days[*i]).expect("checked: a date");
            if day == req.today && p.player.tonight_left.is_some() {
                *share *= part.counted(if limit.open_today() { 1.0 } else { 0.0 });
            } else {
                starts.push(Start { day, value: part.share * p.night(*i), chance: part.chance });
                whose.push((n, at, part));
            }
        }
    }
    let made = best_use(&starts, limit, req.today).made;
    for (&(n, at, part), &made) in whose.iter().zip(&made) {
        side[n].1[at].1 *= part.counted(made);
    }
    limit.before + limit.today + crate::sum(starts.iter().zip(&made).map(|(s, made)| s.chance * made))
}

/// A side's projected final: the score so far plus every counting player's points
/// (`points_projection`), to 2 decimals.
fn projection(current: f64, side: &[Held]) -> f64 {
    let counted = side.iter().filter(|(p, _)| p.player.counts);
    round(current + pyfloat::sum(counted.map(|(p, days)| p.points(days))), 2)
}

/// What a move's game days are expected to score on the side it makes, whose limit may leave some out.
fn points_of(p: &Priced, mut days: Vec<Counted>, side: &[Held]) -> f64 {
    let his = side.iter().find(|(other, _)| std::ptr::eq(*other, p)).map_or(&[][..], |(_, days)| days);
    for (i, share) in &mut days {
        *share = his.iter().find(|(on, _)| on == i).map_or(*share, |(_, counted)| *counted);
    }
    p.points(&days)
}

/// `matchup_odds.points_chance`: the chance the matchup is won from both scores so far and both
/// projected finals; None when nothing is scored or projected.
pub fn points_chance(
    your_score: f64,
    opponent_score: f64,
    your_projected: f64,
    opponent_projected: f64,
    noise: Noise,
) -> Option<f64> {
    let finals = (pyfloat::max(your_projected, your_score), pyfloat::max(opponent_projected, opponent_score));
    let typical = pyfloat::sum([finals.0, finals.1]) / 2.0;
    if typical <= 0.0 {
        return None;
    }
    Some(win_chance(your_score, finals.0 - your_score, opponent_score, finals.1 - opponent_score, typical, noise))
}

/// The what-if (see the module docstring).
pub fn answer(req: &MatchupRequest, source: Option<&dyn Source>) -> Result<MatchupAnswer, Refused> {
    check(req)?;
    let w = scoring_for(req.sport, &req.weights, &req.position_weights, req.categories.as_deref(), source, BAD)?;
    let prices = source.map(|s| Prices::under(s, &w));
    let prices = prices.as_ref();
    let yours: Vec<Priced> = req.you.iter().map(|p| price(p, req, prices)).collect();
    let theirs: Vec<Priced> = req.opponent.iter().map(|p| price(p, req, prices)).collect();
    let adds: Vec<Priced> = req.adds.iter().map(|p| price(p, req, prices)).collect();
    let end = Some(req.last_day + 1);
    let of = |who: Who| match who {
        Who::Roster(i) => &yours[i],
        Who::Add(i) => &adds[i],
    };

    // the moves in day order (a stable sort, as the backend's), on one roster
    let mut holdings: Vec<Holding> =
        (0..yours.len()).map(|i| Holding { who: Who::Roster(i), start: None, end: None }).collect();
    let mut order: Vec<&MoveIn> = req.moves.iter().collect();
    order.sort_by_key(|m| m.day);
    let mut applied = Vec::with_capacity(order.len());
    let mut moved: Vec<[Option<Who>; 2]> = Vec::with_capacity(order.len());
    for m in order {
        let mut who = [None; 2];
        let mut drop_games = 0;
        if let Some(id) = m.drop {
            let Some(held) = holdings.iter_mut().find(|h| h.end.is_none() && of(h.who).player.player_id == Some(id))
            else {
                return Err(Refused::new(BAD, format!("player {id} is not on the roster on day {}", m.day)));
            };
            held.end = Some(m.day);
            who[1] = Some(held.who);
            drop_games = of(held.who).days(Some(m.day), end).len() as i64;
        }
        let mut add_games = 0;
        if let Some(id) = m.add {
            if holdings.iter().any(|h| h.end.is_none() && of(h.who).player.player_id == Some(id)) {
                return Err(Refused::new(BAD, format!("player {id} is already on the roster on day {}", m.day)));
            }
            let i = adds.iter().position(|p| p.player.player_id == Some(id)).expect("checked: the add is listed");
            holdings.push(Holding { who: Who::Add(i), start: Some(m.day), end: None });
            who[0] = Some(Who::Add(i));
            if adds[i].player.counts {
                add_games = adds[i].days(Some(m.day), end).len() as i64;
            }
        }
        moved.push(who);
        let (add_points, drop_points) = (0.0, 0.0);
        applied.push(Applied { day: m.day, add: m.add, add_games, add_points, drop: m.drop, drop_games, drop_points });
    }

    // every player and the game days he counts for: his holdings', merged in holding order
    let mut merged: Vec<(Who, Vec<Counted>)> = Vec::new();
    for h in &holdings {
        let days = of(h.who).days(h.start, h.end.or(end).min(end));
        match merged.iter_mut().find(|(who, _)| *who == h.who) {
            Some((_, all)) => all.extend(days),
            None => merged.push((h.who, days)),
        }
    }
    let mut after: Vec<Held> = merged.into_iter().map(|(who, days)| (of(who), days)).collect();
    let mut before: Vec<Held> = yours.iter().map(|p| (p, p.days(None, end))).collect();
    let mut opponent: Vec<Held> = theirs.iter().map(|p| (p, p.days(None, end))).collect();
    let limit = req.limit.as_ref().map(|[limit, their_limit]| CategoryRow {
        key: limit.stat.clone(),
        you_before: round(keep_to(limit, &mut before, req), 2),
        you_after: round(keep_to(limit, &mut after, req), 2),
        opponent: round(keep_to(their_limit, &mut opponent, req), 2),
    });
    for (m, [add, drop]) in applied.iter_mut().zip(moved) {
        let points = |who: Option<Who>| match who {
            Some(who) if of(who).player.counts => {
                // who was yours before the moves is weighed on the side he leaves
                let side = if matches!(who, Who::Roster(_)) { &before } else { &after };
                round(points_of(of(who), of(who).days(Some(m.day), end), side), 2)
            }
            _ => 0.0,
        };
        (m.add_points, m.drop_points) = (points(add), points(drop));
    }

    let figures = match (&req.categories, &req.base) {
        (Some(cats), Some(base)) => {
            // each side's totals at the end, and what of the minimum's stat it still gets
            let totals = |side: &[Held], base: &Base| {
                let mut future = BTreeMap::new();
                for (p, days) in side.iter().filter(|(p, _)| p.player.counts) {
                    p.adds(days, &mut future);
                }
                let to_come = req.minimum.as_ref().and_then(|m| future.get(&m.stat)).copied().unwrap_or(0.0);
                (categories::overlay(cats, base, &future), to_come)
            };
            Some((totals(&before, &base[0]), totals(&after, &base[0]), totals(&opponent, &base[1])))
        }
        _ => None,
    };

    let you = Yours { before: projection(req.current[0], &before), after: projection(req.current[0], &after) };
    let opponent = projection(req.current[1], &opponent);
    let mut minimum = None;
    let (win_chance, categories) = match (&figures, &req.categories, &req.base) {
        (Some(((before, to_come), (after, to_come_after), (theirs, their_to_come))), Some(cats), Some(base)) => {
            let forfeits = |to_come: f64| {
                let of = |m| Forfeits::of(req.sport, m, [to_come, *their_to_come]);
                req.minimum.as_ref().map(of).unwrap_or_default()
            };
            minimum = req.minimum.as_ref().map(|m| CategoryRow {
                key: m.stat.clone(),
                you_before: round(m.so_far[0] + to_come, 2),
                you_after: round(m.so_far[0] + to_come_after, 2),
                opponent: round(m.so_far[1] + their_to_come, 2),
            });
            let ends = |yours: &BTreeMap<String, f64>, to_come: f64| {
                let races = categories::races(cats, base, [yours, theirs]);
                let forfeits = forfeits(to_come);
                (categories::compare(cats, yours, theirs, forfeits), categories::chance(req.sport, &races, forfeits))
            };
            let ((record, chance), (record_after, chance_after)) =
                (ends(before, *to_come), ends(after, *to_come_after));
            // a side that will have no innings has no ERA to show, and nobody leads it
            let shown = |c: &&Category| {
                !c.is_rate() || c.higher_is_better || [before, after, theirs].iter().all(|m| m.contains_key(&c.key))
            };
            let rows = cats
                .iter()
                .filter(shown)
                .map(|c| {
                    let at = |m: &BTreeMap<String, f64>| round(m.get(&c.key).copied().unwrap_or(0.0), 4);
                    CategoryRow {
                        key: c.key.clone(),
                        you_before: at(before),
                        you_after: at(after),
                        opponent: at(theirs),
                    }
                })
                .collect();
            let figures = CategoryFigures { rows, before: record, after: record_after };
            (Chance { before: chance, after: chance_after }, Some(figures))
        }
        _ => {
            let chance = |yours: f64| points_chance(req.current[0], req.current[1], yours, opponent, req.sport.noise());
            (Chance { before: chance(you.before), after: chance(you.after) }, None)
        }
    };
    if categories
        .iter()
        .flat_map(|f| f.rows.iter())
        .chain(&minimum)
        .any(|r| ![r.you_before, r.you_after, r.opponent].iter().all(|x| x.is_finite()))
    {
        return Err(Refused::new(BAD, "a projected category total is not a number (lines or totals too large)"));
    }
    // a value or score near f64's limit can overflow in a sum or product: refused, never sent as null
    let numbers = [you.before, you.after, opponent]
        .into_iter()
        .chain([win_chance.before, win_chance.after].into_iter().flatten());
    if !numbers.chain(applied.iter().flat_map(|m| [m.add_points, m.drop_points])).all(f64::is_finite) {
        return Err(Refused::new(BAD, "a projected total is not a number (values or scores too large)"));
    }
    let all = yours.iter().chain(&theirs).chain(&adds);
    Ok(MatchupAnswer {
        win_chance,
        you,
        opponent,
        moves: applied,
        priced: all.clone().filter(|p| p.nights.is_some()).count(),
        players: all.count(),
        categories,
        limit,
        minimum,
    })
}
