//! A move tested against the league: a trade, an add or a drop re-projected for both teams it
//! touches (the backend's `league_moves.apply_move` and `move_test`, whose docstring has the
//! reasoning, as of backend commit `203c502`, the last that has it). Nothing here sends a move.
//!
//! The move counts from `from_day`, tomorrow by default. The players received sit on the bench
//! until a lineup is set. Each roster must fit the league's spots (every lineup slot and the bench;
//! IR holds its own): a move that leaves you over is refused, so you pick the drop. A partner left
//! over drops the player worth least to them over the rest of the season, and a partner left with a
//! spot the trade opened picks up the best free agent left. The league is projected twice with the
//! same runs, as it is and with the moved rosters, and both teams' numbers are set side by side.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::price::{Player, Priced, Roster};
use crate::projection::{project, MatchupProjection, MatchupStatus, Moved, TeamProjection};
use crate::request::LeagueRequest;
use crate::values::{final_matchup, window_days, Day};
use crate::{r1, round, Refused};

/// A move named by ESPN ids. `partner` is the league team on the other side of a trade.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveIn {
    #[serde(default)]
    pub give: Vec<i64>,
    #[serde(default)]
    pub get: Vec<i64>,
    #[serde(default)]
    pub add: Vec<i64>,
    #[serde(default)]
    pub drop: Vec<i64>,
    #[serde(default)]
    pub partner: Option<i64>,
    /// The day it counts from; tomorrow when not given.
    #[serde(default)]
    pub from_day: Option<NaiveDate>,
}

/// A move tested: the league with and without it, for both teams it touches.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MoveTest {
    /// The day the move counts from.
    pub from_day: NaiveDate,
    #[serde(rename = "move")]
    pub mv: AppliedMove,
    pub you: MovedTeam,
    /// The other side of a trade.
    pub partner: Option<MovedTeam>,
    /// Your matchups still to be decided.
    pub matchups: Vec<MovedMatchup>,
    /// The seasons played out for the odds; 0 once the playoffs are on.
    pub simulations: usize,
    pub in_playoffs: bool,
    /// Weeks with games the NBA hasn't set yet.
    pub incomplete_weeks: Vec<i64>,
}

/// The move as it was tested, with what the partner had to do to fit it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct AppliedMove {
    pub partner_league_team_id: Option<i64>,
    pub partner_name: Option<String>,
    pub give: Vec<MovePlayer>,
    pub get: Vec<MovePlayer>,
    pub add: Vec<MovePlayer>,
    pub drop: Vec<MovePlayer>,
    /// Whom the partner drops to fit the trade.
    pub partner_drops: Vec<MovePlayer>,
    /// Whom the partner picks up into a spot the trade opened.
    pub partner_adds: Vec<MovePlayer>,
    /// Roster spots the move leaves you.
    pub open_spots: usize,
}

/// A player in a move.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MovePlayer {
    pub name: String,
    pub espn_id: Option<i64>,
    /// His NBA id.
    pub player_id: Option<i64>,
    pub nba_team: Option<String>,
    pub positions: Vec<&'static str>,
    /// The ESPN lineup slot he is in; null for a free agent.
    pub slot: Option<String>,
    pub per_game: f64,
    /// His worth over the rest of the fantasy season; null without an ESPN id.
    pub season_value: Option<f64>,
    /// His worth over the window searched; null in a move test, which has no window.
    pub window_value: Option<f64>,
    /// Whether the engine projects him.
    pub projected: bool,
}

/// A team before and after a move.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MovedTeam {
    pub league_team_id: i64,
    pub team_name: String,
    pub before: Outlook,
    pub after: Outlook,
    pub change: OutlookChange,
}

/// A team's average weeks still to come and its odds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Outlook {
    pub regular_season_week: Option<f64>,
    pub regular_season_rank: Option<usize>,
    pub playoff_week: Option<f64>,
    pub playoff_rank: Option<usize>,
    pub projected_wins: Option<f64>,
    pub playoff_odds: Option<f64>,
    pub title_odds: Option<f64>,
}

/// An outlook after a move less the one before it; null where either is. A rank that falls is an
/// improvement.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct OutlookChange {
    pub regular_season_week: Option<f64>,
    pub regular_season_rank: Option<i64>,
    pub playoff_week: Option<f64>,
    pub playoff_rank: Option<i64>,
    pub projected_wins: Option<f64>,
    pub playoff_odds: Option<f64>,
    pub title_odds: Option<f64>,
}

/// One of your matchups before and after a move.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MovedMatchup {
    pub matchup: i64,
    pub status: MatchupStatus,
    pub playoffs: bool,
    /// The calendar weeks it is played over.
    pub weeks: Vec<i64>,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    /// Whether one of its weeks has games the NBA hasn't set yet.
    pub schedule_incomplete: bool,
    /// Your opponent's name; null when it isn't known yet.
    pub opponent: Option<String>,
    pub opponent_league_team_id: Option<i64>,
    pub before: MatchupOutlook,
    pub after: MatchupOutlook,
}

/// How a matchup looks for you.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MatchupOutlook {
    /// Your projected score.
    pub you: Option<f64>,
    /// Its rank in the league; 1 is best.
    pub rank: Option<usize>,
    pub opponent_score: Option<f64>,
    pub win_chance: Option<f64>,
    /// The projected score of the team you trade with, whoever it plays; null without a trade.
    pub partner: Option<f64>,
}

fn refuse<T>(code: &str, message: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::new(code, message))
}

/// The players a roster holds outside IR: every lineup slot and the bench.
pub fn roster_limit(roster_slots: &BTreeMap<String, i64>) -> usize {
    roster_slots.iter().filter(|(s, _)| s.as_str() != "IR").map(|(_, &n)| n.max(0) as usize).sum()
}

fn active(players: &[Player]) -> usize {
    players.iter().filter(|p| p.slot.as_deref() != Some("IR")).count()
}

/// Each player's points over `days` if every game he plays counts, by ESPN id: what a manager drops
/// the least of and picks up the most of.
pub fn worth<'a>(players: impl IntoIterator<Item = &'a Player>, days: &[Day]) -> HashMap<i64, f64> {
    let mut out = HashMap::new();
    for p in players {
        let Some(id) = p.espn_id else { continue };
        let total: f64 = days.iter().filter_map(|&(d, _)| p.night(d)).map(|n| n.worth()).sum();
        out.insert(id, total);
    }
    out
}

fn value_of(value: &HashMap<i64, f64>, p: &Player) -> f64 {
    p.espn_id.and_then(|id| value.get(&id)).copied().unwrap_or(0.0)
}

/// A roster after a trade fitted to its spots: over them (and over what it held before), it drops
/// its least worth outside IR, never a player it just received; left with a spot the trade opened,
/// it picks up the best of `pool` not `taken`. Returns the roster, its drops and its adds.
fn fit(
    mut players: Vec<Player>,
    before: usize,
    limit: usize,
    received: &BTreeSet<i64>,
    pool: &[Player],
    taken: &mut BTreeSet<i64>,
    value: &HashMap<i64, f64>,
) -> (Vec<Player>, Vec<Player>, Vec<Player>) {
    let mut drops = Vec::new();
    let mut adds = Vec::new();
    let room = limit.max(before);
    while active(&players) > room {
        let low = players
            .iter()
            .enumerate()
            .filter(|(_, p)| p.slot.as_deref() != Some("IR") && !p.espn_id.is_some_and(|id| received.contains(&id)))
            .min_by(|(_, a), (_, b)| {
                value_of(value, a)
                    .partial_cmp(&value_of(value, b))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.name.cmp(&b.name))
            })
            .map(|(i, _)| i);
        let Some(i) = low else { break };
        drops.push(players.remove(i));
    }
    let want = limit.min(before);
    let mut sorted: Vec<&Player> = pool.iter().collect();
    sorted.sort_by(|a, b| {
        value_of(value, b)
            .partial_cmp(&value_of(value, a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    for f in sorted {
        if active(&players) >= want {
            break;
        }
        let Some(id) = f.espn_id else { continue };
        if taken.contains(&id) {
            continue;
        }
        taken.insert(id);
        players.push(f.benched());
        adds.push(f.clone());
    }
    (players, drops, adds)
}

/// A move made on the rosters it touches.
pub struct Applied {
    pub rosters: HashMap<i64, Roster>,
    pub give: Vec<Player>,
    pub get: Vec<Player>,
    pub add: Vec<Player>,
    pub drop: Vec<Player>,
    pub partner_drops: Vec<Player>,
    pub partner_adds: Vec<Player>,
    pub open_spots: usize,
}

/// The rosters the move touches, after it. `value` is each player's worth over the rest of the
/// season (`worth`), which picks a partner's drop and pickup.
pub fn apply_move(
    req: &LeagueRequest,
    priced: &Priced,
    mv: &MoveIn,
    value: &HashMap<i64, f64>,
) -> Result<Applied, Refused> {
    let Some(mine) = req.mine else {
        return refuse("LEAGUE_MOVE_NO_TEAM", "Court Vision could not tell which team in this league is yours");
    };
    let ids: Vec<i64> = mv.give.iter().chain(&mv.get).chain(&mv.add).chain(&mv.drop).copied().collect();
    if ids.is_empty() {
        return refuse("LEAGUE_MOVE_EMPTY", "Pick a player to trade, add or drop");
    }
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return refuse("LEAGUE_MOVE_BAD_PLAYER", "A player is in the move twice");
    }
    let trade = !mv.give.is_empty() || !mv.get.is_empty();
    let partner = if trade {
        let Some(pid) = mv.partner else {
            return refuse("LEAGUE_MOVE_NO_PARTNER", "A trade needs the team on the other side");
        };
        if pid == mine {
            return refuse("LEAGUE_MOVE_BAD_PARTNER", "A trade is with another team in your league");
        }
        match priced.rosters.iter().find(|r| r.league_team_id == pid) {
            Some(r) => Some(r),
            None => return refuse("LEAGUE_MOVE_BAD_PARTNER", "That team isn't in your league"),
        }
    } else {
        None
    };
    let Some(me) = priced.rosters.iter().find(|r| r.league_team_id == mine) else {
        return refuse("LEAGUE_MOVE_NO_TEAM", "Court Vision could not tell which team in this league is yours");
    };
    let find = |players: &[Player], id: i64| players.iter().find(|p| p.espn_id == Some(id)).cloned();
    for &pid in mv.give.iter().chain(&mv.drop) {
        if find(&me.players, pid).is_none() {
            return refuse("LEAGUE_MOVE_NOT_YOURS", format!("Player {pid} isn't on your roster"));
        }
    }
    if let Some(partner) = partner {
        for &pid in &mv.get {
            if find(&partner.players, pid).is_none() {
                return refuse(
                    "LEAGUE_MOVE_NOT_THEIRS",
                    format!("Player {pid} isn't on {}'s roster", partner.team_name),
                );
            }
        }
    }
    for &pid in &mv.add {
        if find(&priced.free_agents, pid).is_none() {
            return refuse(
                "LEAGUE_MOVE_NOT_FREE",
                format!("Player {pid} isn't among the free agents Court Vision read (the most owned)"),
            );
        }
    }
    let give: Vec<Player> = mv.give.iter().filter_map(|&i| find(&me.players, i)).collect();
    let drop: Vec<Player> = mv.drop.iter().filter_map(|&i| find(&me.players, i)).collect();
    let get: Vec<Player> = mv.get.iter().filter_map(|&i| partner.and_then(|p| find(&p.players, i))).collect();
    let add: Vec<Player> = mv.add.iter().filter_map(|&i| find(&priced.free_agents, i)).collect();
    let out: BTreeSet<i64> = mv.give.iter().chain(&mv.drop).copied().collect();
    let mut after: Vec<Player> =
        me.players.iter().filter(|p| !p.espn_id.is_some_and(|id| out.contains(&id))).cloned().collect();
    after.extend(get.iter().chain(&add).map(Player::benched));
    let limit = roster_limit(&req.roster_slots);
    let before = active(&me.players);
    if active(&after) > limit.max(before) {
        let over = active(&after) - limit.max(before);
        let drops = if over == 1 { "a drop".to_string() } else { format!("{over} drops") };
        return refuse(
            "LEAGUE_MOVE_ROSTER_FULL",
            format!("That leaves you {over} over your {limit} roster spots: add {drops}"),
        );
    }
    let open_spots = limit.saturating_sub(active(&after));
    let mut rosters = HashMap::new();
    rosters.insert(mine, Roster { players: after, ..me.clone() });

    let (mut partner_drops, mut partner_adds) = (Vec::new(), Vec::new());
    if let Some(partner) = partner {
        let got: BTreeSet<i64> = mv.get.iter().copied().collect();
        let mut kept: Vec<Player> =
            partner.players.iter().filter(|p| !p.espn_id.is_some_and(|id| got.contains(&id))).cloned().collect();
        kept.extend(give.iter().map(Player::benched));
        let received: BTreeSet<i64> = mv.give.iter().copied().collect();
        let mut taken: BTreeSet<i64> = mv.add.iter().copied().collect();
        let held = active(&partner.players);
        let (kept, drops, adds) = fit(kept, held, limit, &received, &priced.free_agents, &mut taken, value);
        if active(&kept) > limit.max(held) {
            return refuse(
                "LEAGUE_MOVE_PARTNER_ROSTER_FULL",
                format!("{} has no player to drop for that trade", partner.team_name),
            );
        }
        partner_drops = drops;
        partner_adds = adds;
        rosters.insert(partner.league_team_id, Roster { players: kept, ..partner.clone() });
    }
    Ok(Applied { rosters, give, get, add, drop, partner_drops, partner_adds, open_spots })
}

/// The positions a player is listed at, off the lineup slots he can fill.
pub fn positions(sport: Sport, slots: &BTreeSet<String>) -> Vec<&'static str> {
    sport.slots().positions().iter().map(String::as_str).filter(|p| slots.contains(*p)).collect()
}

/// A player in a move: his points per game and his worth over the rest of the season.
pub fn player_row(sport: Sport, p: &Player, value: &HashMap<i64, f64>) -> MovePlayer {
    MovePlayer {
        name: p.name.clone(),
        espn_id: p.espn_id,
        player_id: p.player_id,
        nba_team: p.team.clone(),
        positions: positions(sport, &p.slots),
        slot: p.slot.clone(),
        per_game: r1(p.per_game),
        season_value: p.espn_id.map(|id| r1(value.get(&id).copied().unwrap_or(0.0))),
        window_value: None,
        projected: p.projected,
    }
}

fn outlook(t: &TeamProjection) -> Outlook {
    Outlook {
        regular_season_week: t.regular_season_week,
        regular_season_rank: t.regular_season_rank,
        playoff_week: t.playoff_week,
        playoff_rank: t.playoff_rank,
        projected_wins: t.projected_wins,
        playoff_odds: t.playoff_odds,
        title_odds: t.title_odds,
    }
}

fn side(before: &TeamProjection, after: &TeamProjection) -> MovedTeam {
    let (b, a) = (outlook(before), outlook(after));
    let less = |x: Option<f64>, y: Option<f64>, digits| Some(round(y? - x?, digits));
    let places = |x: Option<usize>, y: Option<usize>| Some(y? as i64 - x? as i64);
    let change = OutlookChange {
        regular_season_week: less(b.regular_season_week, a.regular_season_week, 1),
        regular_season_rank: places(b.regular_season_rank, a.regular_season_rank),
        playoff_week: less(b.playoff_week, a.playoff_week, 1),
        playoff_rank: places(b.playoff_rank, a.playoff_rank),
        projected_wins: less(b.projected_wins, a.projected_wins, 1),
        playoff_odds: less(b.playoff_odds, a.playoff_odds, 3),
        title_odds: less(b.title_odds, a.title_odds, 3),
    };
    MovedTeam {
        league_team_id: before.league_team_id,
        team_name: before.team_name.clone(),
        before: b,
        after: a,
        change,
    }
}

fn matchup_view(row: &MatchupProjection, partner: Option<i64>) -> MatchupOutlook {
    MatchupOutlook {
        you: row.benchmark.you,
        rank: row.benchmark.rank,
        opponent_score: row.opponent_score,
        win_chance: row.win_chance,
        partner: partner.and_then(|id| row.scores.iter().find(|s| s.league_team_id == id)).map(|s| s.score),
    }
}

/// The league projected with and without the move, for both teams it touches.
pub fn move_test(req: &LeagueRequest, priced: &Priced, mv: &MoveIn) -> Result<MoveTest, Refused> {
    let today = req.today;
    let from_day = mv.from_day.unwrap_or(today + Duration::days(1)).max(today);
    let final_m = final_matchup(req.regular_season_matchups, req.playoff_teams, priced.rosters.len());
    let (_, days) = window_days(req, priced, req.current_matchup, final_m, from_day);
    let everyone = priced.rosters.iter().flat_map(|r| r.players.iter()).chain(priced.free_agents.iter());
    let value = worth(everyone, &days);
    let applied = apply_move(req, priced, mv, &value)?;
    let before = project(req, priced, None);
    let after = project(req, priced, Some(&Moved { rosters: &applied.rosters, from: from_day }));

    let mine = req.mine.expect("apply_move checked it");
    let side_of = |tid: i64| {
        let row = |teams: &[TeamProjection]| teams.iter().find(|t| t.league_team_id == tid).cloned();
        let (before, after) = (row(&before.teams)?, row(&after.teams)?);
        Some(side(&before, &after))
    };
    let you = side_of(mine).expect("apply_move found your roster");
    let trade = !mv.give.is_empty() || !mv.get.is_empty();
    let them = trade
        .then(|| side_of(mv.partner.expect("apply_move checked it")).expect("apply_move found the partner's roster"));

    let partner = them.as_ref().map(|t| t.league_team_id);
    let after_m: HashMap<i64, &MatchupProjection> = after.matchups.iter().map(|m| (m.matchup, m)).collect();
    let matchups = before
        .matchups
        .iter()
        .filter(|m| m.status != MatchupStatus::Final)
        .filter_map(|m| after_m.get(&m.matchup).map(|a| (m, *a)))
        .map(|(m, a)| MovedMatchup {
            matchup: m.matchup,
            status: m.status,
            playoffs: m.playoffs,
            weeks: m.weeks.clone(),
            start: m.start,
            end: m.end,
            schedule_incomplete: m.schedule_incomplete,
            opponent: m.opponent.clone(),
            opponent_league_team_id: m.opponent_league_team_id,
            before: matchup_view(m, partner),
            after: matchup_view(a, partner),
        })
        .collect();
    let rows = |ps: &[Player]| ps.iter().map(|p| player_row(req.sport, p, &value)).collect::<Vec<_>>();
    Ok(MoveTest {
        from_day,
        mv: AppliedMove {
            partner_league_team_id: if trade { mv.partner } else { None },
            partner_name: them.as_ref().map(|t| t.team_name.clone()),
            give: rows(&applied.give),
            get: rows(&applied.get),
            add: rows(&applied.add),
            drop: rows(&applied.drop),
            partner_drops: rows(&applied.partner_drops),
            partner_adds: rows(&applied.partner_adds),
            open_spots: applied.open_spots,
        },
        you,
        partner: them,
        matchups,
        simulations: after.simulations,
        in_playoffs: after.in_playoffs,
        incomplete_weeks: after.incomplete_weeks,
    })
}
