//! The free agents weighed against the week on the desk: the market's ranked list, one of them with
//! everyone he could replace, and everyone who could replace one roster player.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Source;

use super::check_days;
use super::choices::Choices;
use super::market::{
    drop_candidates, drop_price, open_spots, ranking_drops, strip, FreeAgent, Gain, Strip, Turns, Worth, RANKED,
};
use super::state::{anchor, Desk, DeskFacts};
use crate::pickup_timing::one_day_target;
use crate::week::facts::Facts;
use crate::week::grid::week_roster;
use crate::week::source::DayKind;
use crate::Refused;

/// The most free agents weighed against one roster player.
const REPLACING: usize = 80;
/// The drops tried for each row of the list, and those offered for the one picked: the weakest few,
/// never the stars, whose worth past this week a week's gain can't see.
const TRIED: usize = 5;
const OFFERED: usize = 7;
const SHOWN: usize = 6;

/// Free agents to weigh against what is staged on the Week desk.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PoolRequest {
    pub week: Facts,
    pub desk: DeskFacts,
    pub choices: Choices,
    /// The free agents to weigh, as the backend's search ranks them.
    pub pool: Vec<FreeAgent>,
    pub ask: PoolAsk,
}

/// What to weigh the free agents for.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum PoolAsk {
    /// Everyone, by what he adds to the week.
    #[default]
    Week,
    /// Everyone, by what he adds on a day.
    Day { day: usize },
    /// Everyone he could replace, from the day his add counts. `day` when the list is one day's.
    Drops { player: i64, day: Option<usize>, from: Option<usize> },
    /// Everyone who could take a roster player's place from a day on.
    Replace { player: i64, from: Option<usize> },
}

/// The free agents weighed, and what each does to the week.
#[derive(Clone, Debug, Default, Serialize, PartialEq, JsonSchema)]
pub struct PoolAnswer {
    /// The day searched, when one was asked for: never one already played.
    pub day: Option<usize>,
    /// Open roster spots: an add needs no drop.
    pub room: i64,
    /// Each day's active spots no game fills.
    pub open: Vec<usize>,
    /// The same by the kind of player a spot is for, in a sport with more than one: baseball's hitters, then its
    /// pitchers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_by_kind: Vec<Vec<usize>>,
    /// The roster is priced over the rest of the season, so a row assumes the cheapest player to lose.
    pub priced: bool,
    /// Best first.
    pub rows: Vec<PoolRow>,
    /// When asked for one player's `drops`: each player he could replace.
    pub drops: Vec<Gain>,
}

/// One free agent weighed.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct PoolRow {
    pub player: i64,
    pub worth: Worth,
    /// How often he is expected to play, in a sport whose players take turns. `worth` is then a game he plays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<Turns>,
    pub strip: Vec<Strip>,
    /// What he does to the week, and who leaves for him.
    pub best: Option<Gain>,
}

/// The market. `model`: the sport's model as it stands, for what each day holds in a sport whose players take turns; the
/// desk goes by the same.
pub fn answer(req: &PoolRequest, model: Option<&dyn Source>) -> Result<PoolAnswer, Refused> {
    let asked = match req.ask {
        PoolAsk::Week => [None, None],
        PoolAsk::Day { day } => [Some(day), None],
        PoolAsk::Drops { day, from, .. } => [day, from],
        PoolAsk::Replace { from, .. } => [from, None],
    };
    check_days(&req.week, req.choices.days().chain(asked.into_iter().flatten()))?;
    let desk = Desk::modeled(&req.week, &req.desk, req.choices.clone(), model);
    let grid = desk.base();
    let base = grid.finish();
    let open = open_spots(&grid);
    let days = &desk.source.days;
    let gain = |fa: &FreeAgent, drop: Option<i64>, from: Option<usize>| {
        Gain::of(&base, &desk.finish_with(&[desk.coming(fa, drop, from)]), drop)
    };
    let row = |fa: &FreeAgent, day: Option<usize>, from: Option<usize>, best: Option<Gain>| {
        let him = desk.coming(fa, None, from).player;
        let turns = Turns::of(&him);
        let lands = |day: usize| {
            let spots = open.get(day).map(Vec::as_slice).unwrap_or_default();
            spots.iter().any(|slot| turns.is_none() || Turns::fits(&him, day, *slot, desk.source.sport))
        };
        PoolRow {
            player: fa.player_id,
            worth: fa.worth_to(&him, turns.as_ref(), day, from),
            strip: strip(fa, days, turns.as_ref(), lands, from),
            turns,
            best,
        }
    };
    let picks = Drops::of(&desk);
    let mut out = PoolAnswer { room: desk.room(), priced: picks.priced, ..PoolAnswer::default() };
    match req.ask {
        PoolAsk::Week | PoolAsk::Day { .. } => {
            let asked = if let PoolAsk::Day { day } = req.ask { Some(day) } else { None };
            let first = days.iter().position(|d| d.kind != DayKind::Past);
            out.day = asked.and_then(|day| one_day_target(days.len(), first, day, desk.adds_from));
            let tried = picks.tried(out.room);
            let best = |fa: &FreeAgent| best_of(tried.iter().map(|&drop| gain(fa, drop, None)), out.day);
            let pool = req.pool.iter().take(RANKED);
            out.rows = pool.map(|fa| row(fa, out.day, desk.adds_from, best(fa))).collect();
            // whoever has no game that day is no pickup for it
            let plays = |r: &PoolRow| r.turns.as_ref().zip(out.day).is_none_or(|(turns, day)| turns.plays(day));
            out.rows.retain(plays);
            sort_rows(&mut out.rows, out.day);
        }
        PoolAsk::Drops { player, day, from } => {
            if let Some(fa) = req.pool.iter().find(|f| f.player_id == player) {
                let picked = desk.choices.add.filter(|a| a.player == player).map(|a| a.drop);
                out.day = day;
                out.drops = picks.offered(out.room, picked).into_iter().map(|drop| gain(fa, drop, from)).collect();
                picks.sort(&mut out.drops, day);
                let mut at = 0;
                out.drops.retain(|g| {
                    at += 1;
                    at <= SHOWN || Some(g.drop) == picked
                });
            }
        }
        PoolAsk::Replace { player, from } => {
            let pool = req.pool.iter().take(REPLACING);
            let from_day = from.or(desk.adds_from);
            out.rows = pool.map(|fa| row(fa, None, from_day, Some(gain(fa, Some(player), from)))).collect();
            sort_rows(&mut out.rows, None);
        }
    }
    let table = desk.source.sport.slots();
    if table.split() {
        let of_kind = |day: &Vec<i64>, kind| day.iter().filter(|slot| table.player_kind(**slot) == kind).count();
        out.open_by_kind = open.iter().map(|day| (0..table.kinds()).map(|kind| of_kind(day, kind)).collect()).collect();
    }
    out.open = open.iter().map(Vec::len).collect();
    Ok(out)
}

/// The gain a row is ranked on, of those its drops make: the asked-for day's best, then the week's.
pub(crate) fn best_of(gains: impl Iterator<Item = Gain>, day: Option<usize>) -> Option<Gain> {
    gains.reduce(|best, g| if Gain::best_first(&g, &best, day).is_lt() { g } else { best })
}

fn sort_rows(rows: &mut [PoolRow], day: Option<usize>) {
    let none = Gain { drop: None, week: 0.0, by_day: Vec::new() };
    let gain = |r: &'_ PoolRow| r.best.clone().unwrap_or_else(|| none.clone());
    rows.sort_by(|a, b| Gain::best_first(&gain(a), &gain(b), day));
}

/// Who a pickup could replace, cheapest to lose first: never a protected player, nor one already leaving.
pub(crate) struct Drops<'d> {
    desk: &'d Desk<'d>,
    priced: bool,
}

impl<'d> Drops<'d> {
    pub(crate) fn of(desk: &'d Desk<'d>) -> Self {
        let mut drops = Drops { desk, priced: false };
        let priced = |id: &i64| desk.source.mine.iter().any(|p| p.id == *id && p.season.is_some());
        drops.priced = drops.cheapest(OFFERED).iter().any(priced);
        drops
    }

    /// The drops each free agent's row is tried with (none: an open spot).
    pub(crate) fn tried(&self, room: i64) -> Vec<Option<i64>> {
        ranking_drops(&self.cheapest(TRIED), room, self.priced, &self.desk.held_players())
    }

    fn cheapest(&self, k: usize) -> Vec<i64> {
        let Desk { facts, choices, boards, today, source, .. } = self.desk;
        let mut kept: BTreeSet<i64> = facts.protected.iter().chain(&choices.drops).copied().collect();
        kept.extend(self.desk.locked_in());
        drop_candidates(source, anchor(boards, *today), k, &kept)
    }

    /// The weakest few, an open spot when there is one, and what was picked already.
    fn offered(&self, room: i64, picked: Option<Option<i64>>) -> Vec<Option<i64>> {
        let open = (room > 0).then_some(None);
        let mut out: Vec<Option<i64>> = self.cheapest(OFFERED).into_iter().map(Some).chain(open).collect();
        out.extend(picked.filter(|p| !out.contains(p)));
        out
    }

    /// Cheapest to lose first where the roster is priced (an open spot costs nothing), else best gain.
    fn sort(&self, gains: &mut [Gain], day: Option<usize>) {
        let roster = week_roster(&self.desk.source);
        let cost = |g: &Gain| match g.drop.filter(|_| self.priced) {
            Some(id) => roster.iter().find(|p| p.id == id).map_or(f64::INFINITY, |p| drop_price(p)),
            None => f64::NEG_INFINITY,
        };
        gains.sort_by(|a, b| cost(a).total_cmp(&cost(b)).then(Gain::best_first(a, b, day)));
    }
}
