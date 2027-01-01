//! The Week desk's market: free agents judged by what they add to *this* week. A port of the frontend's
//! `lib/market.ts`, `lib/live-prices.ts` and `sourceFromStreamer` (`lib/week-source.ts`).
//!
//! The search ranks the pool by its own score; the desk ranks it again by the change to your projected
//! week, with the free agent started on his game days where he helps most and the player he replaces
//! gone. That gain is the week's grid with the move less the grid without it, so nothing here prices a
//! lineup of its own.
//!
//! The two sides of a move are priced on different windows. The free agent is worth each of his games
//! left at that night's own price; the player given up is worth the rest of the season, because a drop
//! cannot be taken back.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::week::board::LineupState;
use crate::week::grid::{round1, CellState, DayTotal, Finish, Incoming, SeatGroup, Takes, WeekGrid};
use crate::week::source::{
    is_out_status, slots_from_positions, DayGame, DayKind, GameStatus, SourcePlayer, WeekDay, WeekSource,
};

/// How many of the pool a list ranks, one grid for each free agent and candidate drop: every one the
/// backend reads, since a free agent about to break out can be the last of them.
pub const RANKED: usize = 150;

/// A free agent as the backend's search gives him (`StreamerPlayerResp`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "MarketFreeAgent")]
#[serde(default)]
pub struct FreeAgent {
    pub player_id: i64,
    pub nba_player_id: Option<i64>,
    pub name: String,
    pub team: String,
    pub valid_positions: Vec<String>,
    pub injury_status: Option<String>,
    /// "free_agent" or "waivers".
    pub acquisition_status: Option<String>,
    pub avg_points_last_n: Option<f64>,
    pub avg_points_season: f64,
    /// The days left in the period he plays, by day index.
    pub game_days: Vec<usize>,
    /// His expected points on each of `game_days`, where the engine prices him.
    pub live_values: Option<Vec<f64>>,
    pub games_remaining: i64,
}

impl FreeAgent {
    /// His expected points on each of his game days; none when he is not priced.
    fn nightly(&self) -> Option<BTreeMap<usize, f64>> {
        let values = self.live_values.as_ref().filter(|v| !v.is_empty() && v.len() == self.game_days.len())?;
        Some(self.game_days.iter().copied().zip(values.iter().copied()).collect())
    }

    /// What he is worth a game: on `day` when one is asked for and he is priced there, else across the
    /// games left that a pickup reaches (`from`: the first day it counts). His recent average when the
    /// engine has no price for him there.
    pub fn worth(&self, day: Option<usize>, from: Option<usize>) -> Worth {
        let recent = Worth { value: self.avg_points_last_n.unwrap_or(self.avg_points_season), live: false };
        let Some(prices) = self.nightly() else { return recent };
        if let Some(&value) = day.and_then(|d| prices.get(&d)) {
            return Worth { value, live: true };
        }
        let reached: Vec<f64> = prices.iter().filter(|(d, _)| from.is_none_or(|f| **d >= f)).map(|(_, v)| *v).collect();
        if reached.is_empty() {
            return recent;
        }
        Worth { value: reached.iter().sum::<f64>() / reached.len() as f64, live: true }
    }

    /// Him as a player on the week's grid. `first_day` is the first day the add counts: ESPN puts a
    /// pickup made after the day's first tip on the next day. His opponents and whether today's game
    /// has tipped come from his team's schedule, when it was read.
    pub fn on_grid(
        &self,
        sport: Sport,
        days: &[WeekDay],
        schedule: &[TeamGame],
        first_day: Option<usize>,
    ) -> SourcePlayer {
        let prices = self.nightly();
        let positions: Vec<&str> = self.valid_positions.iter().map(String::as_str).collect();
        let out = is_out_status(self.injury_status.as_deref());
        let game = |d: &WeekDay| {
            if !self.game_days.contains(&d.index) || d.kind == DayKind::Past || first_day.is_some_and(|f| d.index < f) {
                return None;
            }
            let game = schedule.iter().rev().find(|g| g.is_on(d, sport));
            // Today's game only counts if it hasn't tipped.
            if d.kind == DayKind::Today && game.is_some_and(|g| g.status != "scheduled") {
                return None;
            }
            Some(DayGame {
                opp: game.map(|g| format!("{} {}", if g.home { "vs" } else { "@" }, g.opponent)),
                time: None,
                date: game.and_then(TeamGame::day).filter(|on| *on != d.date).map(str::to_string),
                status: GameStatus::Scheduled,
                fpts: None,
                clock: None,
                on_court: false,
                remaining: 1.0,
                out,
                line: None,
                expected: None,
                expected_else: None,
                ruling: None,
            })
        };
        SourcePlayer {
            id: self.player_id,
            name: self.name.clone(),
            team: self.team.clone(),
            nba_id: self.nba_player_id,
            avg: self.worth(None, None).value,
            day_avg: prices.map(|p| days.iter().map(|d| p.get(&d.index).copied()).collect()),
            season: None,
            injury: self.injury_status.clone(),
            eligible: slots_from_positions(sport, &positions),
            games: days.iter().map(game).collect(),
        }
    }
}

/// One game of a free agent's team (`ScheduleGame`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(default)]
pub struct TeamGame {
    /// YYYY-MM-DD, a time after it ignored.
    pub date: String,
    pub home: bool,
    pub opponent: String,
    pub status: String,
}

impl TeamGame {
    /// Its date, without the time.
    fn day(&self) -> Option<&str> {
        self.date.get(..10)
    }

    /// Whether it is one of the games a day's lineup plays.
    pub(crate) fn is_on(&self, day: &WeekDay, sport: Sport) -> bool {
        self.day().is_some_and(|date| day.covers(date, sport))
    }
}

/// What a free agent is worth a game, and by whose figure.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "FreeAgentWorth")]
pub struct Worth {
    /// Points a game.
    pub value: f64,
    /// From the engine's prices (expected points), not his recent average.
    pub live: bool,
}

/// What a move does to your projected week: with one player given up, or none into an open spot.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Gain {
    pub drop: Option<i64>,
    pub week: f64,
    /// The same change, day by day.
    pub by_day: Vec<f64>,
}

impl Gain {
    /// The week with the move less the week without it.
    pub fn of(base: &Finish, after: &Finish, drop: Option<i64>) -> Gain {
        let day = |(i, d): (usize, &DayTotal)| {
            let before = base.days.get(i).and_then(|b| b.projected).unwrap_or(0.0);
            round1(d.projected.unwrap_or(0.0) - before)
        };
        Gain { drop, week: round1(after.week - base.week), by_day: after.days.iter().enumerate().map(day).collect() }
    }

    /// What it is ranked on: a day's change when one is asked for, else the week's.
    fn on(&self, day: Option<usize>) -> f64 {
        day.map_or(self.week, |d| self.by_day.get(d).copied().unwrap_or(0.0))
    }

    /// Best first: the asked-for day, then the week.
    pub fn best_first(a: &Gain, b: &Gain, day: Option<usize>) -> Ordering {
        falling(a.on(day), b.on(day)).then(falling(a.week, b.week))
    }
}

/// The larger first.
fn falling(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

/// The free agent previewed in a roster player's place (none: into an open spot).
pub fn incoming(player: SourcePlayer, drop: Option<i64>, from: Option<usize>, takes: Takes) -> Incoming {
    Incoming { player, replaces: drop.unwrap_or(NOBODY), from, until: None, takes }
}

/// The grid's `replaces` for an add that drops nobody: no player has this id.
const NOBODY: i64 = -1;

/// What giving a roster player up costs: his price the rest of the season, or his per-game figure when
/// he has none.
pub fn drop_price(p: &SourcePlayer) -> f64 {
    p.season.unwrap_or(p.avg)
}

/// Who a pickup most plausibly replaces: the `k` players it costs least to give up, cheapest first.
/// Never one on IR (he holds no roster spot worth trading), nor one in `kept`: a protected player, or
/// one already leaving. The cost is the rest of the season's, so a slow fortnight or a week on the
/// injury report does not put a good player on the list.
pub fn drop_candidates(source: &WeekSource, board: Option<&LineupState>, k: usize, kept: &BTreeSet<i64>) -> Vec<i64> {
    let on_ir = |id: i64| {
        let ir = source.sport.slots().ir();
        board.is_some_and(|b| b.players.iter().any(|p| p.player_id == id && p.lineup_slot_id == ir))
    };
    let mut players: Vec<&SourcePlayer> =
        source.mine.iter().filter(|p| !on_ir(p.id) && !kept.contains(&p.id)).collect();
    players.sort_by(|a, b| falling(drop_price(b), drop_price(a)));
    players.iter().take(k).map(|p| p.id).collect()
}

/// The drops a free agent's row is ranked on.
///
/// With the roster priced on the rest of the season the row assumes one: an open spot when there is
/// room (nobody is given up for nothing), else the cheapest player to lose (`drops` come cheapest
/// first), whatever the week says. Never one whose drop would be refused now (`held`: a stream lane's
/// holder, a player leaving for a scheduled pickup) while another is free, or every row would propose a
/// move that can't be sent. Without prices every candidate is tried and the one that does most for the
/// week stands.
pub fn ranking_drops(drops: &[i64], room: i64, priced: bool, held: &BTreeSet<i64>) -> Vec<Option<i64>> {
    if priced {
        if room > 0 {
            return vec![None];
        }
        let free = drops.iter().find(|id| !held.contains(id)).or(drops.first());
        return free.map(|&id| vec![Some(id)]).unwrap_or_default();
    }
    let open = (room > 0).then_some(None);
    drops.iter().map(|&id| Some(id)).chain(open).collect()
}

/// The active spots each day that no counted game fills: where a pickup's game counts without benching
/// anyone. None on a day already played.
pub fn open_spots(grid: &WeekGrid) -> Vec<usize> {
    let day = |d: &WeekDay| {
        if d.kind == DayKind::Past {
            return 0;
        }
        let seats = grid.lineups.seats.get(d.index);
        let open = |i: &usize| {
            let seat = seats.and_then(|s| s.get(*i)).and_then(Option::as_ref);
            seat.is_none_or(|s| !s.cell.counts || s.cell.state == CellState::None)
        };
        let active = grid.lineups.slots.iter().enumerate().filter(|(_, s)| s.group == SeatGroup::Active);
        active.map(|(i, _)| i).filter(open).count()
    };
    grid.days.iter().map(day).collect()
}

/// A free agent's day at a glance: a game that lands in an open spot, one that benches somebody, one too
/// soon to count, or none.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "FreeAgentDay")]
#[serde(rename_all = "lowercase")]
pub enum Strip {
    None,
    Past,
    Open,
    Busy,
}

/// His week, a day at a time. `first_day`: the first day he would count.
pub fn strip(fa: &FreeAgent, days: &[WeekDay], open: &[usize], first_day: Option<usize>) -> Vec<Strip> {
    let day = |d: &WeekDay| {
        if !fa.game_days.contains(&d.index) {
            Strip::None
        } else if d.kind == DayKind::Past || first_day.is_some_and(|f| d.index < f) {
            Strip::Past
        } else if open.get(d.index).is_some_and(|&n| n > 0) {
            Strip::Open
        } else {
            Strip::Busy
        }
    };
    days.iter().map(day).collect()
}
