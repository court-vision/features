//! The trade finder on the league request ("Facts in Python, processing in Rust", step 2b): the
//! league priced from the engine in process (`fantasy::price`), the finder's inputs worked out from
//! it, the search run (`trade_find`), and its answer put in rows.
//!
//! The backend's `services/league_moves.py` did the first and the last part in Python
//! (`trade_inputs`, `Lineups.register`, `trades_response`) and sent the search its numbers. Here
//! they come from the engine's nights: a day's expected points are that night's line under the
//! league's weights times the chance he plays it, where Python priced every night at one value per
//! game. The rest is the Python's, step for step:
//!
//! - The move counts from `from_day` (tomorrow by default). The window is matchups `first` to
//!   `last` from that day on; each player's worth is his points over the rest of the season if every
//!   game he plays counts.
//! - The lineups are over the window's days with games. A player's points a day are kept above 0
//!   only, and only for a player with a seat in the lineup.
//! - Players are registered in the search's order (the free agents by worth, then your roster, then
//!   the rosters searched), so players sharing a key share the first one's lineups.
//! - A player's `value` in the search bounds what he adds on a day: the most of his points per game
//!   and his best day, so a night priced above his average still fits under it.

use std::collections::{BTreeSet, HashMap};

use chrono::{Duration, NaiveDate};
use fantasy::moves::{roster_limit, worth, MovePlayer};
use fantasy::price::{Player, Priced};
use fantasy::request::LeagueRequest;
use fantasy::seat::active_slots;
use fantasy::values::{final_matchup, window_days, window_range, WindowIn};
use fantasy::{r1, Refused};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{Sport, KINDS};

use crate::trade_find::{self, py_sum, Pickup, TradePlayer, TradeRequest, TradeResult, TradeRoster};

/// Points a week each side must gain for a found trade to be kept.
pub const MIN_GAIN: f64 = 1.0;
pub const TRADES_KEPT: usize = 20;
/// The most kept trades that bring you the same player.
pub const PER_PLAYER: usize = 2;
/// The two-player trades valued in full in one search (the backend asks for ten times Python's).
pub const VALUED: usize = 400;
/// The most free-agent moves a side is counted as making alone before a trade.
pub const PICKUPS: usize = 3;
/// More than any search needs: the bound on `valued`.
pub const MOST_VALUED: usize = 50_000;

fn default_kept() -> usize {
    TRADES_KEPT
}

fn default_valued() -> usize {
    VALUED
}

/// The trades both sides gain from over a window, best for you first, and each side's own pickups.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct FoundTrades {
    /// The day a trade counts from.
    pub from_day: NaiveDate,
    /// The window's first and last day from then on.
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub days: i64,
    pub trades: Vec<FoundTrade>,
    /// The pickups that gain you the most without a trade.
    pub free_agent_moves: Vec<FreeAgentMove>,
    /// The same for the teams searched.
    pub partner_free_agent_moves: Vec<PartnerFreeAgentMove>,
    /// Trades looked at, those of them valued in full, and those both sides gain from.
    pub tried: usize,
    pub valued: usize,
    pub both_gain: usize,
    /// Whether every trade worth valuing was valued.
    pub complete: bool,
    pub lineups_valued: usize,
}

/// A trade both sides gain from. The gains are points over the window, and a week of it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct FoundTrade {
    /// The players each side gives, such as `2-for-1`.
    pub kind: String,
    pub partner_league_team_id: i64,
    pub partner_name: String,
    pub give: Vec<MovePlayer>,
    pub get: Vec<MovePlayer>,
    /// Whom you pick up into a spot the trade opens, and drop to fit it.
    pub add: Vec<MovePlayer>,
    pub drop: Vec<MovePlayer>,
    /// The same for the partner.
    pub partner_adds: Vec<MovePlayer>,
    pub partner_drops: Vec<MovePlayer>,
    pub you_gain: f64,
    pub them_gain: f64,
    pub you_gain_week: f64,
    pub them_gain_week: f64,
}

/// A pickup that gains a team points over the window.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct FreeAgentMove {
    pub add: MovePlayer,
    /// Null when there is a spot open for him.
    pub drop: Option<MovePlayer>,
    pub gain: f64,
    pub gain_week: f64,
}

/// A pickup another team would gain from.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PartnerFreeAgentMove {
    pub partner_league_team_id: i64,
    pub partner_name: String,
    #[serde(flatten)]
    pub pickup: FreeAgentMove,
}

/// The search: your protected players by ESPN id (never offered or dropped), one partner to search
/// alone, the day the trade counts from, how many to keep and value in full. Left out of the body,
/// it is the same as `{}`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct SearchIn {
    #[serde(default)]
    pub protected: Vec<i64>,
    #[serde(default)]
    pub partner: Option<i64>,
    #[serde(default)]
    pub from_day: Option<NaiveDate>,
    #[serde(default = "default_kept")]
    pub kept: usize,
    #[serde(default = "default_valued")]
    pub valued: usize,
}

impl Default for SearchIn {
    fn default() -> Self {
        SearchIn {
            protected: Vec::new(),
            partner: None,
            from_day: None,
            kept: default_kept(),
            valued: default_valued(),
        }
    }
}

fn refuse<T>(code: &str, message: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::new(code, message))
}

/// Python's `check_search`: what a trade search of the league can't start for.
fn check_search(req: &LeagueRequest, partner: Option<i64>) -> Result<i64, Refused> {
    let Some(mine) = req.mine else {
        return refuse("LEAGUE_MOVE_NO_TEAM", "Court Vision could not tell which team in this league is yours");
    };
    if !req.rosters.iter().any(|r| r.league_team_id == mine) {
        return refuse("LEAGUE_MOVE_NO_TEAM", "Court Vision could not tell which team in this league is yours");
    }
    if let Some(p) = partner {
        if p == mine || !req.rosters.iter().any(|r| r.league_team_id == p) {
            return refuse("LEAGUE_MOVE_BAD_PARTNER", "That team isn't another team in your league");
        }
    }
    Ok(mine)
}

/// What the finder searches from (Python's `TradeInputs`).
struct Inputs<'a> {
    from_day: NaiveDate,
    /// The window's days from `from_day` on, each with the NBA teams that play it.
    window: Vec<fantasy::values::Day<'a>>,
    /// Every player's worth over the rest of the season, by ESPN id.
    value: HashMap<i64, f64>,
    span: i64,
    per_week: f64,
    /// None: the window has no days (Python's inf).
    min_total: Option<f64>,
    limit: usize,
    slots: Vec<String>,
}

fn inputs<'a>(
    req: &LeagueRequest,
    priced: &'a Priced,
    first: i64,
    last: i64,
    from_day: Option<NaiveDate>,
) -> Inputs<'a> {
    let tomorrow = req.today + Duration::days(1);
    let from_day = from_day.unwrap_or(tomorrow).max(req.today);
    let (_, window) = window_days(req, priced, first, last, from_day);
    let final_m = final_matchup(req.regular_season_matchups, req.playoff_teams, req.rosters.len());
    let (_, season) = window_days(req, priced, req.current_matchup, final_m, from_day);
    let everyone = priced.rosters.iter().flat_map(|r| r.players.iter()).chain(priced.free_agents.iter());
    let value = worth(everyone, &season);
    let span = match (window.first(), window.last()) {
        (Some(a), Some(b)) => (b.0 - a.0).num_days() + req.sport.days_per_period(),
        _ => 0,
    };
    let per_week = if span > 0 { 7.0 / span as f64 } else { 0.0 };
    let min_total = (per_week != 0.0).then(|| MIN_GAIN / per_week);
    Inputs {
        from_day,
        window,
        value,
        span,
        per_week,
        min_total,
        limit: roster_limit(&req.roster_slots),
        slots: active_slots(&req.roster_slots),
    }
}

/// A key's lineups.
#[derive(Clone)]
struct Lineup {
    /// The seats he can fill.
    seats: Vec<usize>,
    /// The days he fills others (`TradePlayer::seats_on`).
    seats_on: Vec<(usize, Vec<usize>)>,
    /// His points on each window day he scores.
    ev: Vec<(usize, f64)>,
}

impl Lineup {
    /// Each day in the kind of slot he is worth the most in. `seats` are those of his first day's kind.
    fn of(p: &Player, days: &[NaiveDate], slots: &[String]) -> Lineup {
        let by_kind: [Vec<usize>; KINDS] = std::array::from_fn(|kind| seats_of(p.slots_for(kind), slots));
        let mut ev = Vec::new();
        let mut kinds = Vec::new();
        for (i, d) in days.iter().enumerate().filter(|_| p.team.is_some()) {
            let Some((kind, night)) = p.nights.get(d).and_then(|n| n.best()) else { continue };
            let points = night.expected();
            if points > 0.0 && (!by_kind[kind].is_empty() || slots.is_empty()) {
                ev.push((i, points));
                kinds.push((i, kind));
            }
        }
        let usual = kinds.first().map_or(0, |&(_, kind)| kind);
        let other = kinds.iter().filter(|&&(_, kind)| kind != usual);
        Lineup { seats: by_kind[usual].clone(), seats_on: other.map(|&(i, k)| (i, by_kind[k].clone())).collect(), ev }
    }
}

/// The search's players and their lineups (Python's `Lineups.register` and `trades_request`).
struct Built {
    request: TradeRequest,
    /// The request's players, by index.
    players: Vec<Player>,
    /// Each key's points over the window if every game counts (`Lineups.raw`).
    raw: HashMap<i64, f64>,
}

/// The seats (indices into `slots`) a player can fill: his slots among the lineup's, by name, each
/// name's seats in order (Python's `seat_indices`).
fn seats_of(his: &BTreeSet<String>, slots: &[String]) -> Vec<usize> {
    let mut names: Vec<&str> = slots.iter().map(String::as_str).filter(|s| his.contains(*s)).collect();
    names.sort();
    names.dedup();
    names.iter().flat_map(|name| slots.iter().enumerate().filter(move |(_, s)| s == name).map(|(j, _)| j)).collect()
}

fn build(priced: &Priced, inp: &Inputs, mine: i64, search: &SearchIn) -> Built {
    let worth_of = |p: &Player| p.espn_id.and_then(|id| inp.value.get(&id)).copied().unwrap_or(0.0);
    // the lineups' days: the window's with games
    let days: Vec<NaiveDate> = inp.window.iter().filter(|(_, teams)| !teams.is_empty()).map(|&(d, _)| d).collect();

    // every player once: the rosters searched in the league's order, then the free agents with an
    // ESPN id (Python's `ref` order); a player without one gets a negative stand-in key
    let searched: Vec<&fantasy::price::Roster> = priced
        .rosters
        .iter()
        .filter(|r| r.league_team_id == mine || search.partner.is_none_or(|p| r.league_team_id == p))
        .collect();
    let mut players: Vec<Player> = Vec::new();
    let mut keys: Vec<i64> = Vec::new();
    let mut stand_in = 0i64;
    let mut key_for = |p: &Player| {
        p.espn_id.unwrap_or_else(|| {
            stand_in -= 1;
            stand_in
        })
    };
    let mut rosters = Vec::new();
    for r in &searched {
        let mut held = Vec::new();
        for p in &r.players {
            held.push(players.len());
            keys.push(key_for(p));
            players.push(p.clone());
        }
        rosters.push(TradeRoster { league_team_id: r.league_team_id, players: held });
    }
    let mut free_agents = Vec::new();
    for p in priced.free_agents.iter().filter(|p| p.espn_id.is_some()) {
        free_agents.push(players.len());
        keys.push(key_for(p));
        players.push(p.clone());
    }

    // lineups are registered in the search's order: the free agents by worth, then your roster,
    // then the others searched; a key's lineups are its first player's
    let mut order: Vec<usize> = free_agents.clone();
    order.sort_by(|&a, &b| {
        worth_of(&players[b])
            .partial_cmp(&worth_of(&players[a]))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| players[a].name.cmp(&players[b].name))
    });
    let mine_at = searched.iter().position(|r| r.league_team_id == mine).expect("checked: your roster");
    order.extend(rosters[mine_at].players.iter().copied());
    for (i, r) in rosters.iter().enumerate() {
        if i != mine_at {
            order.extend(r.players.iter().copied());
        }
    }
    let mut lineups: HashMap<i64, Lineup> = HashMap::new();
    for &n in &order {
        let p = &players[n];
        lineups.entry(keys[n]).or_insert_with(|| Lineup::of(p, &days, &inp.slots));
    }

    let raw: HashMap<i64, f64> = lineups.iter().map(|(&k, l)| (k, py_sum(l.ev.iter().map(|&(_, x)| x)))).collect();
    let mut protected = search.protected.clone();
    protected.sort();
    protected.dedup();
    let trade_players = players
        .iter()
        .zip(&keys)
        .map(|(p, &key)| {
            let Lineup { seats, seats_on, ev } = lineups[&key].clone();
            // a bound on what he adds a day: his best day, when a night is priced above his average
            let best_day = ev.iter().map(|&(_, x)| x).fold(p.per_game, f64::max);
            TradePlayer {
                key,
                espn_id: p.espn_id,
                name: p.name.clone(),
                value: best_day,
                worth: worth_of(p),
                ir: p.slot.as_deref() == Some("IR"),
                seats,
                seats_on,
                ev,
            }
        })
        .collect();
    let request = TradeRequest {
        days: days.len(),
        seats: inp.slots.len(),
        players: trade_players,
        rosters,
        free_agents,
        mine,
        partner: search.partner,
        protected,
        limit: inp.limit as i64,
        min_total: inp.min_total,
        kept: search.kept,
        valued: search.valued,
        per_player: PER_PLAYER,
        pickups: PICKUPS,
        // the finder's rules where they have changed: a partner's own moves are plain ones, and plain
        // on the rest-of-season price alone
        plain_partners: true,
        plain_worth_only: true,
    };
    Built { request, players, raw }
}

/// A player in a found trade, with his worth over the window (every game he plays counted).
fn player_row(sport: Sport, p: &Player, key: i64, inp: &Inputs, raw: &HashMap<i64, f64>) -> MovePlayer {
    MovePlayer {
        window_value: Some(r1(raw.get(&key).copied().unwrap_or(0.0))),
        ..fantasy::moves::player_row(sport, p, &inp.value)
    }
}

/// The search in rows (Python's `trades_response`).
fn rows(req: &LeagueRequest, inp: &Inputs, built: &Built, found: &TradeResult) -> FoundTrades {
    let names: HashMap<i64, &str> = req.rosters.iter().map(|r| (r.league_team_id, r.team_name.as_str())).collect();
    let name = |team: i64| names.get(&team).copied().unwrap_or("").to_string();
    let row = |n: usize| player_row(req.sport, &built.players[n], built.request.players[n].key, inp, &built.raw);
    let many = |ns: &[usize]| ns.iter().map(|&n| row(n)).collect::<Vec<_>>();
    let pickup = |m: &Pickup| FreeAgentMove {
        add: row(m.add),
        drop: m.drop.map(&row),
        gain: r1(m.gain),
        gain_week: r1(m.gain * inp.per_week),
    };
    FoundTrades {
        from_day: inp.from_day,
        start: inp.window.first().map(|d| d.0),
        end: inp.window.last().map(|d| d.0),
        days: inp.span,
        trades: found
            .trades
            .iter()
            .map(|t| FoundTrade {
                kind: format!("{}-for-{}", t.give.len(), t.get.len()),
                partner_league_team_id: t.partner,
                partner_name: name(t.partner),
                give: many(&t.give),
                get: many(&t.get),
                add: many(&t.add),
                drop: many(&t.drop),
                partner_adds: many(&t.partner_adds),
                partner_drops: many(&t.partner_drops),
                you_gain: r1(t.you),
                them_gain: r1(t.them),
                you_gain_week: r1(t.you * inp.per_week),
                them_gain_week: r1(t.them * inp.per_week),
            })
            .collect(),
        free_agent_moves: found.free_agent_moves.iter().map(pickup).collect(),
        partner_free_agent_moves: found
            .partner_free_agent_moves
            .iter()
            .map(|m| PartnerFreeAgentMove {
                partner_league_team_id: m.league_team_id,
                partner_name: name(m.league_team_id),
                pickup: pickup(m),
            })
            .collect(),
        tried: found.tried,
        valued: found.valued,
        both_gain: found.both_gain,
        complete: found.complete,
        lineups_valued: found.lineups_valued,
    }
}

/// The request the search runs on, for the parity tests.
pub fn trade_request(
    req: &LeagueRequest,
    priced: &Priced,
    window: &WindowIn,
    search: &SearchIn,
) -> Result<TradeRequest, Refused> {
    let (mine, first, last) = resolve(req, window, search)?;
    let inp = inputs(req, priced, first, last, search.from_day);
    Ok(build(priced, &inp, mine, search).request)
}

fn resolve(req: &LeagueRequest, window: &WindowIn, search: &SearchIn) -> Result<(i64, i64, i64), Refused> {
    if search.kept == 0 || search.valued > MOST_VALUED {
        return refuse("LEAGUE_BAD_REQUEST", format!("kept at least 1, valued at most {MOST_VALUED}"));
    }
    // the window first, then the search, as the backend checks them
    let final_m = final_matchup(req.regular_season_matchups, req.playoff_teams, req.rosters.len());
    let (first, last) = window_range(window, req.current_matchup, req.regular_season_matchups, final_m)?;
    let mine = check_search(req, search.partner)?;
    Ok((mine, first, last))
}

/// The trades both teams gain from over the window, best for you first (the backend's
/// `league_moves.find_trades`' answer, field for field).
pub fn find_trades(
    req: &LeagueRequest,
    priced: &Priced,
    window: &WindowIn,
    search: &SearchIn,
) -> Result<FoundTrades, Refused> {
    let (mine, first, last) = resolve(req, window, search)?;
    let inp = inputs(req, priced, first, last, search.from_day);
    let built = build(priced, &inp, mine, search);
    trade_find::check(&built.request).map_err(|e| Refused::new("LEAGUE_BAD_REQUEST", e.0))?;
    let found = trade_find::find_trades(&built.request).map_err(|e| Refused::new("LEAGUE_BAD_REQUEST", e.0))?;
    Ok(rows(req, &inp, &built, &found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fantasy::price::{ByKind, Night};

    #[test]
    fn a_player_fills_the_seats_of_what_he_does_that_day() {
        let day = |d: u32| NaiveDate::from_ymd_opt(2027, 5, d).unwrap();
        let names = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<BTreeSet<String>>();
        let night = |value: f64| Night { value, chance: 1.0 };
        let player = |nights: Vec<(NaiveDate, ByKind)>| Player {
            name: "Player 1".into(),
            espn_id: Some(1),
            player_id: Some(1),
            team: Some("SD".into()),
            slots: names(&["UTIL", "SP", "P"]),
            by_kind: vec![names(&["UTIL"]), names(&["SP", "P"])],
            slot: None,
            projected: true,
            unplayed: false,
            nights: nights.into_iter().collect(),
            per_game: 5.0,
        };
        let slots: Vec<String> = ["C", "P", "P", "SP", "UTIL"].map(String::from).to_vec();
        let days = [day(3), day(4), day(5), day(6)];
        let bat = ByKind::default().and(0, night(4.0));
        let both =
            Lineup::of(&player(vec![(day(3), bat), (day(4), bat.and(1, night(15.0))), (day(5), bat)]), &days, &slots);
        assert_eq!((both.seats, both.seats_on), (vec![4], vec![(1, vec![1, 2, 3])]));
        assert_eq!(both.ev, [(0, 4.0), (1, 15.0), (2, 4.0)]);
        // one who only pitches, and would cost points on the 5th
        let arm = |value: f64| ByKind::default().and(1, night(value));
        let pitcher = Lineup::of(&player(vec![(day(4), arm(12.0)), (day(5), arm(-1.0))]), &days, &slots);
        assert_eq!((pitcher.seats, pitcher.seats_on, pitcher.ev), (vec![1, 2, 3], vec![], vec![(1, 12.0)]));
    }
}
