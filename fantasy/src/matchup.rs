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
//! Without the engine every player counts his stored average, so the figures are the backend's own,
//! to the cent. A category league sends no weights and isn't asked.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use engine::pyfloat;
use serde::{Deserialize, Serialize};

use crate::odds::win_chance;
use crate::price::{Source, Weights};
use crate::stream::{game_day_prices, REACH_DAYS};
use crate::{round, Refused};

pub const BAD: &str = "MATCHUP_BAD_REQUEST";
/// The most players a side holds (ESPN's largest rosters, with IR).
pub const MAX_PLAYERS: usize = 64;
/// The most moves (and players added) one what-if carries.
pub const MAX_MOVES: usize = 32;
/// The most days a matchup spans (two-week playoff rounds, the merged All-Star week).
pub const MAX_DAYS: i64 = 31;

fn yes() -> bool {
    true
}

/// A player as the projection sees him.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SidePlayer {
    /// NBA id; None when the provider's player is unmapped (never priced, never moved).
    #[serde(default)]
    pub player_id: Option<i64>,
    pub name: String,
    /// Our stored average per game under the league's scoring.
    pub value: f64,
    /// The matchup days (0-based from `start`), today on, that his team plays.
    pub game_days: Vec<i64>,
    /// Off IR and not injured: counts toward the projection.
    #[serde(default = "yes")]
    pub counts: bool,
}

/// One roster move: from `day` on, `add` (one of the request's `adds`) is on the roster and `drop`
/// is off it. Either may be absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoveIn {
    pub day: i64,
    #[serde(default)]
    pub add: Option<i64>,
    #[serde(default)]
    pub drop: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchupRequest {
    /// The matchup's first day: game days and move days count from it.
    pub start: NaiveDate,
    /// The fantasy day: prices run from it.
    pub today: NaiveDate,
    /// The matchup's last day, as a day index.
    pub last_day: i64,
    pub weights: BTreeMap<String, f64>,
    /// The scores so far: yours, the opponent's.
    pub current: [f64; 2],
    pub you: Vec<SidePlayer>,
    pub opponent: Vec<SidePlayer>,
    /// The players the moves add, by NBA id.
    #[serde(default)]
    pub adds: Vec<SidePlayer>,
    #[serde(default)]
    pub moves: Vec<MoveIn>,
}

/// A move as applied: who came in and went out, the games that changed hands and what they are
/// expected to score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Yours {
    pub before: f64,
    pub after: f64,
}

/// The chance the matchup is won; None with nothing scored or projected yet.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chance {
    pub before: Option<f64>,
    pub after: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
}

// ------------------------------------------------------------------ the check

pub fn check(req: &MatchupRequest) -> Result<(), Refused> {
    let bad = |m: String| Err(Refused::new(BAD, m));
    if !(0..=MAX_DAYS).contains(&req.last_day) {
        return bad(format!("the matchup's last day is 0 to {MAX_DAYS}"));
    }
    let today = (req.today - req.start).num_days();
    if !(0..=MAX_DAYS).contains(&today) {
        return bad(format!("today is 0 to {MAX_DAYS} days into the matchup"));
    }
    // every date the what-if reaches (a game day, the engine's reach from today) is a date
    if req.start.checked_add_signed(Duration::days(MAX_DAYS + REACH_DAYS)).is_none() {
        return bad("the matchup's dates are past the last date there is".into());
    }
    if req.weights.values().any(|w| !w.is_finite()) || req.current.iter().any(|c| !c.is_finite()) {
        return bad("every weight and score is a number".into());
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
            if !p.value.is_finite() {
                return bad(format!("{}'s value is not a number", p.name));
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

/// A player and his priced game days (None: his stored average for each game).
struct Priced<'a> {
    player: &'a SidePlayer,
    nights: Option<Vec<f64>>,
}

impl Priced<'_> {
    /// His game days within `[from, until)`.
    fn days(&self, from: Option<i64>, until: Option<i64>) -> Vec<usize> {
        let p = self.player;
        (0..p.game_days.len())
            .filter(|&i| from.is_none_or(|f| p.game_days[i] >= f) && until.is_none_or(|u| p.game_days[i] < u))
            .collect()
    }

    /// What those game days are expected to score: the engine's nights, or his stored average for
    /// each (one product, as the backend's `value * games`).
    fn points(&self, days: &[usize]) -> f64 {
        match &self.nights {
            Some(n) => pyfloat::sum(days.iter().map(|&i| n[i])),
            None => self.player.value * days.len() as f64,
        }
    }
}

fn price<'a>(p: &'a SidePlayer, req: &MatchupRequest, source: Option<&dyn Source>, w: &Weights) -> Priced<'a> {
    let nights = source.and_then(|s| game_day_prices(p.player_id, &p.game_days, req.start, req.today, s, w));
    Priced { player: p, nights }
}

/// A side's projected final: the score so far plus every counting player's points
/// (`points_projection`), to 2 decimals.
fn projection(current: f64, counted: &[(&Priced, f64)]) -> f64 {
    round(current + pyfloat::sum(counted.iter().filter(|(p, _)| p.player.counts).map(|(_, pts)| *pts)), 2)
}

/// `matchup_odds.points_chance`: the chance the matchup is won from both scores so far and both
/// projected finals; None when nothing is scored or projected.
pub fn points_chance(
    your_score: f64,
    opponent_score: f64,
    your_projected: f64,
    opponent_projected: f64,
) -> Option<f64> {
    let finals = (pyfloat::max(your_projected, your_score), pyfloat::max(opponent_projected, opponent_score));
    let typical = pyfloat::sum([finals.0, finals.1]) / 2.0;
    if typical <= 0.0 {
        return None;
    }
    Some(win_chance(your_score, finals.0 - your_score, opponent_score, finals.1 - opponent_score, typical))
}

/// The what-if (see the module docstring).
pub fn answer(req: &MatchupRequest, source: Option<&dyn Source>) -> Result<MatchupAnswer, Refused> {
    check(req)?;
    let w = Weights::of(&req.weights);
    let yours: Vec<Priced> = req.you.iter().map(|p| price(p, req, source, &w)).collect();
    let theirs: Vec<Priced> = req.opponent.iter().map(|p| price(p, req, source, &w)).collect();
    let adds: Vec<Priced> = req.adds.iter().map(|p| price(p, req, source, &w)).collect();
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
    for m in order {
        let (mut drop_games, mut drop_points) = (0, 0.0);
        if let Some(id) = m.drop {
            let Some(held) = holdings.iter_mut().find(|h| h.end.is_none() && of(h.who).player.player_id == Some(id))
            else {
                return Err(Refused::new(BAD, format!("player {id} is not on the roster on day {}", m.day)));
            };
            held.end = Some(m.day);
            let p = of(held.who);
            let days = p.days(Some(m.day), end);
            drop_games = days.len() as i64;
            if p.player.counts {
                drop_points = round(p.points(&days), 2);
            }
        }
        let (mut add_games, mut add_points) = (0, 0.0);
        if let Some(id) = m.add {
            if holdings.iter().any(|h| h.end.is_none() && of(h.who).player.player_id == Some(id)) {
                return Err(Refused::new(BAD, format!("player {id} is already on the roster on day {}", m.day)));
            }
            let i = adds.iter().position(|p| p.player.player_id == Some(id)).expect("checked: the add is listed");
            holdings.push(Holding { who: Who::Add(i), start: Some(m.day), end: None });
            if adds[i].player.counts {
                let days = adds[i].days(Some(m.day), end);
                add_games = days.len() as i64;
                add_points = round(adds[i].points(&days), 2);
            }
        }
        applied.push(Applied { day: m.day, add: m.add, add_games, add_points, drop: m.drop, drop_games, drop_points });
    }

    // every player and the points he counts for: his holdings' game days, merged in holding order
    let mut merged: Vec<(Who, Vec<usize>)> = Vec::new();
    for h in &holdings {
        let days = of(h.who).days(h.start, h.end.or(end).min(end));
        match merged.iter_mut().find(|(who, _)| *who == h.who) {
            Some((_, all)) => all.extend(days),
            None => merged.push((h.who, days)),
        }
    }
    let after: Vec<(&Priced, f64)> = merged.iter().map(|(who, days)| (of(*who), of(*who).points(days))).collect();
    let before: Vec<(&Priced, f64)> = yours.iter().map(|p| (p, p.points(&p.days(None, end)))).collect();
    let opponent: Vec<(&Priced, f64)> = theirs.iter().map(|p| (p, p.points(&p.days(None, end)))).collect();

    let you = Yours { before: projection(req.current[0], &before), after: projection(req.current[0], &after) };
    let opponent = projection(req.current[1], &opponent);
    let chance = |yours: f64| points_chance(req.current[0], req.current[1], yours, opponent);
    let win_chance = Chance { before: chance(you.before), after: chance(you.after) };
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
    })
}
