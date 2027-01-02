//! What each day of the week holds for a player, by his sport's model, which is asked of every game to come of both
//! sides.
//!
//! A basketball player has a game whenever his team has, and his board says what it is worth to a lineup: his points if
//! he plays at the chance that he does. His row shows the two apart, which only the model can say, and the opponent's
//! players are on no board of ours, so what a game of theirs is worth is the model's own word (`DayGame::priced`). None
//! of it changes what your lineups are planned by.
//!
//! Where a sport's players don't all play whenever their team does, the model is what the days go by. A baseball team
//! plays every day and a starting pitcher pitches one in five, and one who hits too is worth something else in a
//! hitter's slot. So there each game carries what he adds in a slot of each kind, and how likely it is that he starts
//! it (`Holds`).
//!
//! - A day he is hardly likely to pitch on isn't his (`HIS`): he rests, and adds nothing to it.
//! - A league's limit on starts is laid over a side's week (`counted`): each start in its lineups has the chance that
//!   it still counts when its day comes, and a lineup planned for it leaves out the ones that are better kept for
//!   others (`saved`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use sport::{ByKind, Night, Scoring, Source, Sport, KINDS};

use super::facts::DayHeld;
use super::plan::{plan_day, PlanCandidate, PlanSlot};
use super::source::{avg_on, costs_on, DayGame, GameStatus, SourcePlayer, StatLine, WeekSource};
use crate::limits::{best_use, with_room, Limit, Part, Start, StartDay};
use crate::price::Prices;

/// Less likely than this to pitch on a day, it isn't his.
const HIS: f64 = 0.05;
/// A start is left to others when that is more likely than not the best use of the limit.
const KEPT: f64 = 0.5;

/// His day without what is hardly likely to come.
pub(crate) fn his_own(nights: ByKind, sport: Sport) -> ByKind {
    let held = nights.kinds().filter(|(kind, night)| sport.plays_daily(*kind) || night.chance >= HIS);
    held.fold(ByKind::default(), |all, (kind, night)| all.and(kind, night))
}

/// What a day holds for a player by the kind of slot he is in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Holds {
    nights: ByKind,
    /// The kind of slot he would start the game in, and how much of that night is the start.
    start: Option<(usize, Part)>,
    /// The kinds of player he is in the game as, once it is under way: one who bats isn't pitching for that.
    seen: [bool; KINDS],
}

impl Holds {
    /// From what the sport's model, or the asker, says of the day. None once the game is over.
    pub fn of(nights: ByKind, start: Option<(usize, Part)>, game: &DayGame, sport: Sport) -> Option<Holds> {
        if game.status == GameStatus::Final {
            return None;
        }
        // a game under way that he is in is one he plays
        let line = game.line.as_ref().filter(|_| game.status == GameStatus::Live && game.appeared());
        let seen = std::array::from_fn(|kind| {
            let first = sport.first_stats(kind);
            let has = |stat: &&str| line.is_some_and(|line| line.stats.get(*stat).is_some_and(|n| *n > 0.0));
            line.is_some() && (first.is_empty() || first.iter().any(has))
        });
        let sure = |night: Night| Night { chance: night.chance.max(1.0), ..night };
        let in_it = nights.kinds().filter(|(kind, _)| seen[*kind]);
        let nights = in_it.fold(his_own(nights, sport), |all, (kind, night)| all.and(kind, sure(night)));
        // and once he pitches in it, his line says whether he started it
        let took = (0..KINDS).find(|&kind| seen[kind] && !sport.plays_daily(kind)).zip(line);
        let started = |line: &StatLine| sport.turn_stat().and_then(|stat| line.stats.get(stat).copied());
        let start = took.map(|(kind, line)| (kind, Part::of(started(line), 1.0))).or(start);
        let his = |(kind, part): &(usize, Part)| part.chance >= HIS && nights.in_kind(*kind).is_some();
        Some(Holds { nights, start: start.filter(his), seen })
    }

    /// What an asker says of it.
    pub fn said(days: &[DayHeld], game: &DayGame, sport: Sport) -> Option<Holds> {
        let known = || days.iter().filter(|d| d.kind < KINDS && d.chance > 0.0);
        let nights =
            known().fold(ByKind::default(), |all, d| all.and(d.kind, Night { value: d.value, chance: d.chance }));
        let start = known().find(|d| d.starts > 0.0).map(|d| (d.kind, Part::of(Some(d.starts / d.chance), d.chance)));
        Holds::of(nights, start, game, sport)
    }

    /// His day in a slot for a kind of player; with no kind, as on the bench, in the one he is worth the most in. None
    /// when it isn't his.
    pub fn night(&self, kind: Option<usize>) -> Option<Night> {
        kind.map_or_else(|| self.nights.night(), |kind| self.nights.in_kind(kind))
    }

    /// The kind of slot he is worth the most in; None when the day isn't his.
    pub fn best(&self) -> Option<usize> {
        self.nights.best().map(|(kind, _)| kind)
    }

    /// Whether he isn't expected to play there, and hasn't.
    pub fn rests(&self, kind: Option<usize>) -> bool {
        let in_it = kind.map_or_else(|| self.seen.contains(&true), |kind| self.seen[kind]);
        !in_it && self.night(kind).is_none()
    }

    /// What he may be lined up as, the kind he is worth the most as first. `saved`: he doesn't make the start he could
    /// that day (`saved`). Empty when he rests or would cost his side points.
    pub fn as_what(&self, saved: bool) -> Vec<(usize, Night)> {
        let starts = self.start.filter(|(_, part)| saved && part.mostly()).map(|(kind, _)| kind);
        let his = |(kind, night): &(usize, Night)| Some(*kind) != starts && night.expected() >= 0.0;
        let mut kinds: Vec<(usize, Night)> = self.nights.kinds().filter(his).collect();
        kinds.sort_by(|a, b| b.1.expected().total_cmp(&a.1.expected()));
        kinds
    }

    /// The games he is expected to play there.
    pub fn games(&self, kind: Option<usize>) -> f64 {
        self.night(kind).map_or(0.0, |night| night.chance)
    }

    /// The start he may make there, or is making.
    pub fn start(&self, kind: Option<usize>) -> Option<Part> {
        self.start.filter(|(his, _)| kind.is_none_or(|kind| kind == *his)).map(|(_, part)| part)
    }
}

/// A sport's model under one league's scoring, over the days of a week.
pub struct DayWorth<'a> {
    prices: Prices<'a>,
    sport: Sport,
    days: Vec<Option<NaiveDate>>,
}

impl<'a> DayWorth<'a> {
    /// None for a league whose scoring isn't said.
    pub fn of(
        source: &WeekSource,
        scoring: impl FnOnce() -> Option<Scoring>,
        model: &'a dyn Source,
    ) -> Option<DayWorth<'a>> {
        let prices = Prices::under(model, &scoring()?);
        Some(DayWorth { prices, sport: source.sport, days: source.days.iter().map(|d| d.on()).collect() })
    }

    /// What the days still to play hold for a player, a game a day. One the model doesn't know, and one the asker has
    /// spoken for, is left as he is.
    pub fn lay_over(&self, id: Option<i64>, games: &mut [Option<DayGame>]) {
        let Some((id, his)) = id.zip(self.prices.player(id)) else { return };
        for (game, day) in games.iter_mut().zip(&self.days) {
            let (Some(game), Some(day)) = (game, *day) else { continue };
            if !self.sport.slots().split() {
                let asked = game.status != GameStatus::Final && day >= self.prices.source.known_from();
                game.priced(asked.then(|| (his.on)(day).night()).flatten());
                continue;
            }
            if game.holds.is_some() || !self.prices.source.knows(id, day) {
                continue;
            }
            let nights = (his.on)(day);
            let start = self.sport.turn_stat().and_then(|stat| {
                nights.kinds().filter(|(kind, _)| !self.sport.plays_daily(*kind)).find_map(|(kind, _)| {
                    let line = self.prices.source.line_on(id, day, kind)?;
                    let part = Part::of(line.line.get(stat).copied(), line.chance);
                    part.is_start().then_some((kind, part))
                })
            });
            game.hold(Holds::of(nights, start, game, self.sport));
        }
    }
}

/// A start of one side's on a day of the week.
pub struct Turn {
    id: i64,
    day: usize,
    start: Start,
    /// He is there to start, and not one who relieves and starts now and then.
    mostly: bool,
    /// The slots he could make it in.
    slots: BTreeSet<i64>,
}

impl Turn {
    /// What a day's game has of one; none when it has begun or he is out of it. `seat`: the kind of player his slot in
    /// that day's lineup is for, and there he makes it whatever comes. One who isn't lined up yet makes it where it
    /// adds something, in one of `slots` that is for who starts. One who adds more at bat may still make it on a day
    /// the hitters' slots are full, so it stands at 0: made while there are starts to spare, and never for a better one.
    pub fn of(
        id: i64,
        day: usize,
        on: NaiveDate,
        game: &DayGame,
        seat: Option<usize>,
        slots: &[i64],
        sport: Sport,
    ) -> Option<Turn> {
        let holds = game.holds.filter(|_| game.status == GameStatus::Scheduled && !game.out)?;
        let (kind, part) = holds.start.filter(|(kind, _)| seat.is_none_or(|seat| seat == *kind))?;
        let lined_up = seat.is_some();
        let night = holds.nights.in_kind(kind)?.expected();
        let instead = holds.nights.kinds().find(|(k, n)| *k != kind && n.expected() > 0.0);
        let value = if lined_up { part.share * night } else { StartDay { part, instead }.gain(night).max(0.0) };
        let start = Start { day: on, value, chance: part.chance, fixed: lined_up };
        let slots = slots.iter().copied().filter(|slot| sport.slots().player_kind(*slot) == kind).collect();
        (lined_up || night >= 0.0).then(|| Turn { id, day, start, mostly: part.mostly(), slots })
    }
}

/// For each of a side's starts, by whose and when, the chance that it is made and still counts under the limit. The
/// ones not lined up yet are used as well as they can be, as many a day as the lineup has room for. `today`: the day
/// what was used today counts on; the eve of a week to come.
pub fn counted(turns: &[Turn], slots: &[PlanSlot], limit: &Limit, today: NaiveDate) -> HashMap<(i64, usize), f64> {
    let mut by_day: BTreeMap<usize, Vec<&Turn>> = BTreeMap::new();
    turns.iter().for_each(|t| by_day.entry(t.day).or_default().push(t));
    let mut made: HashMap<(i64, usize), f64> = turns.iter().map(|t| ((t.id, t.day), 0.0)).collect();
    let mut fits: Vec<&Turn> = Vec::new();
    for of_day in by_day.values() {
        let (fixed, free): (Vec<&Turn>, Vec<&Turn>) = of_day.iter().copied().partition(|t| t.start.fixed);
        let room: BTreeMap<i64, i64> = slots.iter().map(|s| (s.slot_id, s.count)).collect();
        let starts: Vec<(Start, BTreeSet<i64>)> = free.iter().map(|t| (t.start, t.slots.clone())).collect();
        let fit = with_room(&starts, &room);
        fits.extend(fixed);
        fits.extend(free.into_iter().zip(fit).filter(|(_, fits)| *fits).map(|(t, _)| t));
    }
    let starts: Vec<Start> = fits.iter().map(|t| t.start).collect();
    made.extend(fits.iter().zip(best_use(&starts, limit, today).made).map(|(t, made)| ((t.id, t.day), made)));
    made
}

/// A side's starts as its lineups stand, and how likely each is to count when its day comes.
pub struct Lined {
    turns: Vec<Turn>,
    made: HashMap<(i64, usize), f64>,
    /// The limit was used up before today: a start under way counts for nothing either.
    shut: bool,
}

impl Lined {
    /// `turns` are all lined up. `limit`: the league's, if it has one, and the day what was used today counts on.
    pub fn of(turns: Vec<Turn>, limit: Option<(&Limit, NaiveDate)>) -> Lined {
        let made = limit.map(|(limit, today)| counted(&turns, &[], limit, today)).unwrap_or_default();
        Lined { turns, made, shut: limit.is_some_and(|(limit, _)| !limit.open_today()) }
    }

    /// How much of what he adds that day in a slot for a kind of player still counts.
    pub fn share(&self, id: i64, day: usize, game: &DayGame, kind: Option<usize>) -> f64 {
        let made = match game.status {
            GameStatus::Live => self.shut.then_some(0.0),
            _ => self.made.get(&(id, day)).copied(),
        };
        let part = game.holds.and_then(|holds| holds.start(kind));
        part.zip(made).map_or(1.0, |(part, made)| part.counted(made))
    }

    /// He is there to start, and the limit is used up by then, more likely than not.
    pub fn too_late(&self, id: i64, day: usize) -> bool {
        self.late().any(|turn| turn == (id, day))
    }

    /// Every start that comes too late: whose and when.
    pub fn late(&self) -> impl Iterator<Item = (i64, usize)> + '_ {
        let shut_by_then = |t: &(i64, usize)| self.made.get(t).is_some_and(|made| *made < KEPT);
        self.turns.iter().filter(|t| t.mostly).map(|t| (t.id, t.day)).filter(shut_by_then)
    }

    /// How many starts they are expected to be.
    pub fn to_come(&self) -> f64 {
        self.turns.iter().map(|t| t.start.chance).sum()
    }
}

/// The starts that are better not made, as others need the limit more, or that come too late for it.
pub fn saved(counted: &HashMap<(i64, usize), f64>) -> HashSet<(i64, usize)> {
    counted.iter().filter(|(_, made)| **made < KEPT).map(|(turn, _)| *turn).collect()
}

/// What a swap has to add where everybody plays nearly every day, and a dozen hitters are worth about the same: less
/// than this reads "0.0" on the desk, and isn't a reason to change a lineup.
const SWAP: f64 = 0.05;

/// How he stands before a day's lineup is planned.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stands {
    /// He is in the lineup as it is.
    pub starts: bool,
    /// He doesn't make the start he could that day (`saved`).
    pub saved: bool,
}

/// He, for a day's best lineup: what he is worth as each kind of player he is, in that kind's slots, the one he is worth
/// the most as first. Empty when he rests or would cost his team points.
pub fn candidates(
    p: &SourcePlayer,
    day: usize,
    eligible: Vec<i64>,
    stands: Stands,
    sport: Sport,
) -> Vec<PlanCandidate> {
    let Some(holds) = p.games.get(day).and_then(Option::as_ref).and_then(|g| g.holds) else {
        let plays = !costs_on(p, day);
        return plays.then(|| PlanCandidate { id: p.id, avg: avg_on(p, day), eligible }).into_iter().collect();
    };
    let table = sport.slots();
    let stays = if stands.starts { SWAP } else { 0.0 };
    let as_one = |(kind, night): (usize, Night)| {
        let eligible = eligible.iter().copied().filter(|slot| table.player_kind(*slot) == kind).collect();
        PlanCandidate { id: p.id, avg: night.expected() + stays, eligible }
    };
    holds.as_what(stands.saved).into_iter().map(as_one).collect()
}

/// Of those who are two kinds of player on a day, how many are tried as either. Baseball has one or two in all.
const TRIED: usize = 4;

/// The best lineup of a day (`plan_day`) where a player may be seated as either of the kinds he is (`candidates`): one
/// whose own start finds no free spot still bats.
pub fn plan_either(players: &[Vec<PlanCandidate>], slots: &[PlanSlot], sport: Sport) -> HashMap<i64, i64> {
    let torn: Vec<usize> = (0..players.len()).filter(|&i| players[i].len() > 1).take(TRIED).collect();
    let as_other = |way: usize, i: usize| torn.iter().position(|&t| t == i).is_some_and(|bit| way >> bit & 1 == 1);
    let planned = |way: usize| {
        let of = |(i, his): (usize, &Vec<PlanCandidate>)| his.get(usize::from(as_other(way, i))).cloned();
        let cands: Vec<PlanCandidate> = players.iter().enumerate().filter_map(of).collect();
        let plan = plan_day(&cands, slots, sport);
        let adds: f64 = cands.iter().filter(|c| plan.contains_key(&c.id)).map(|c| c.avg).sum();
        (plan, adds)
    };
    let mut best = planned(0);
    for way in 1..1 << torn.len() {
        let other = planned(way);
        if other.1 > best.1 + 1e-9 {
            best = other;
        }
    }
    best.0
}
