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
//!
//! In a sport whose players take turns (baseball's pitchers) a free agent's team plays every day and he doesn't. There
//! the day's worth that the desk goes by (`week::worth`) says how often he is expected to play on the days a pickup
//! reaches ([`Turns`]), and what he is worth is a game he plays: for a starting pitcher, a start.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::week::board::LineupState;
use crate::week::facts::DayHeld;
use crate::week::grid::{round1, CellState, DayTotal, Finish, Incoming, SeatGroup, Takes, WeekGrid};
use crate::week::source::{
    avg_on, is_out_status, slots_from_positions, DayGame, DayKind, SourcePlayer, WeekDay, WeekSource,
};
use crate::week::worth::Holds;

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
    /// What each of `game_days` holds for him, where the asker knows it better than the sport's model does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Vec<DayHeld>>,
}

impl FreeAgent {
    /// His expected points on each of his game days; none when he is not priced.
    fn nightly(&self) -> Option<BTreeMap<usize, f64>> {
        let values = self.live_values.as_ref().filter(|v| !v.is_empty() && v.len() == self.game_days.len())?;
        Some(self.game_days.iter().copied().zip(values.iter().copied()).collect())
    }

    /// What he is worth a game: a game he plays where players take turns (`Turns`), else one of his team's.
    pub fn worth_to(
        &self,
        player: &SourcePlayer,
        turns: Option<&Turns>,
        day: Option<usize>,
        from: Option<usize>,
    ) -> Worth {
        turns.and_then(|t| t.worth(player, day)).unwrap_or_else(|| self.worth(day, from))
    }

    /// What he is worth a game of his team's: on `day` when one is asked for and he is priced there, else across the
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
            let opp = game.map(|g| format!("{} {}", if g.home { "vs" } else { "@" }, g.opponent));
            let date = game.and_then(TeamGame::day).filter(|on| *on != d.date).map(str::to_string);
            let mut game = DayGame::scheduled(opp, None, date, out);
            let held = self.game_days.iter().position(|day| *day == d.index).and_then(|i| self.holds.get(i));
            game.hold(held.and_then(|held| Holds::said(held, &game, sport)));
            Some(game)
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

/// How often a free agent is expected to play on the days a pickup reaches, in a sport whose players take turns.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "FreeAgentTurns")]
pub struct Turns {
    /// The games he is expected to play.
    pub games: f64,
    /// The starts he is expected to make as a pitcher: as many as his games for one who only starts.
    pub starts: f64,
    /// The chance that he plays, day by day: 0 on a day that isn't his.
    pub days: Vec<f64>,
}

impl Turns {
    /// His, as the desk has his week (`Desk::coming`). None in a sport with one kind of player, and for one its model
    /// doesn't know. A day of his it can't tell of isn't one he rests: the grid plays him in his team's game there, and
    /// so does this.
    pub fn of(player: &SourcePlayer) -> Option<Turns> {
        let known = player.games.iter().flatten().any(|g| g.holds.is_some());
        let open = |g: &Option<DayGame>| g.as_ref().filter(|g| !g.out).map(|g| g.holds);
        let chance = |g| open(g).map_or(0.0, |holds| holds.map_or(1.0, |h| h.games(None)));
        let days: Vec<f64> = player.games.iter().map(chance).collect();
        let start = |g| open(g).flatten().and_then(|h| h.start(None));
        let starts = player.games.iter().filter_map(start).map(|part| part.chance).fold(0.0, |all, c| all + c);
        known.then(|| Turns { games: days.iter().fold(0.0, |all, c| all + c), starts, days })
    }

    /// Whether a day is one of his.
    pub fn plays(&self, day: usize) -> bool {
        self.days.get(day).is_some_and(|chance| *chance > 0.0)
    }

    /// Whether a day's open spot is one he can play in, as the kind of player the spot is for.
    pub fn fits(player: &SourcePlayer, day: usize, slot: i64, sport: Sport) -> bool {
        let game = player.games.get(day).and_then(Option::as_ref);
        let plays = |g: &DayGame| !g.rests_in(Some(sport.slots().player_kind(slot)));
        player.eligible.contains(&slot) && game.is_some_and(plays)
    }

    /// What he is worth a game he plays: on `day` when it is one of his, else over all of them. None when he has none.
    fn worth(&self, player: &SourcePlayer, day: Option<usize>) -> Option<Worth> {
        let his = |d: &usize| self.plays(*d) && day.is_none_or(|day| day == *d || !self.plays(day));
        let (points, games) = (0..self.days.len())
            .filter(his)
            .fold((0.0, 0.0), |(points, games), d| (points + avg_on(player, d), games + self.days[d]));
        (games > 0.0).then(|| Worth { value: points / games, live: true })
    }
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

/// The active spots each day that no counted game fills, by the slot each is: where a pickup's game counts without
/// benching anyone. None on a day already played.
pub fn open_spots(grid: &WeekGrid) -> Vec<Vec<i64>> {
    let day = |d: &WeekDay| {
        if d.kind == DayKind::Past {
            return Vec::new();
        }
        let seats = grid.lineups.seats.get(d.index);
        let open = |i: usize| {
            let seat = seats.and_then(|s| s.get(i)).and_then(Option::as_ref);
            seat.is_none_or(|s| !s.cell.counts || s.cell.state == CellState::None)
        };
        let active = grid.lineups.slots.iter().enumerate().filter(|(_, s)| s.group == SeatGroup::Active);
        active.filter(|(i, _)| open(*i)).map(|(_, s)| s.slot_id).collect()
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

/// His week, a day at a time. `lands`: whether a day has an open spot for his game. `first_day`: the first day he would
/// count.
pub fn strip(
    fa: &FreeAgent,
    days: &[WeekDay],
    turns: Option<&Turns>,
    lands: impl Fn(usize) -> bool,
    first_day: Option<usize>,
) -> Vec<Strip> {
    let day = |d: &WeekDay| {
        if !fa.game_days.contains(&d.index) {
            Strip::None
        } else if d.kind == DayKind::Past || first_day.is_some_and(|f| d.index < f) {
            Strip::Past
        } else if turns.is_some_and(|t| !t.plays(d.index)) {
            Strip::None
        } else if lands(d.index) {
            Strip::Open
        } else {
            Strip::Busy
        }
    };
    days.iter().map(day).collect()
}
