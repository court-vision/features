//! What each day of the week holds for a player in the slots of each kind, where a sport's players don't all play
//! whenever their team does.
//!
//! A basketball player has a game whenever his team has, and his board says what it is worth. A baseball team plays
//! every day and a starting pitcher pitches one in five, one who hits too is worth something else in a hitter's slot,
//! and the opponent's players are on no board of ours. So there the sport's model is asked of every game to come, for
//! both sides, and each carries its answer (`Holds`): what he adds in a slot of each kind, and how likely it is that
//! he starts it.
//!
//! - A day he is hardly likely to pitch on isn't his (`HIS`): he rests, and adds nothing to it.
//! - A league's limit on starts is laid over a side's week (`counted`): each start in its lineups has the chance that
//!   it still counts when its day comes, and a lineup planned for it leaves out the ones that are better kept for
//!   others (`saved`).
//!
//! In a sport with one kind of player nothing here is laid over anything.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use sport::{ByKind, Night, Scoring, Source, Sport, KINDS};

use super::facts::DayHeld;
use super::plan::{PlanCandidate, PlanSlot};
use super::source::{avg_on, costs_on, DayGame, GameStatus, SourcePlayer, WeekSource};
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
}

impl Holds {
    /// From what the sport's model, or the asker, says of the day. None once the game is over.
    pub fn of(nights: ByKind, start: Option<(usize, Part)>, game: &DayGame, sport: Sport) -> Option<Holds> {
        if game.status == GameStatus::Final {
            return None;
        }
        // a game under way that he is in is one he plays
        let in_it = game.status == GameStatus::Live && game.appeared();
        let sure = |night: Night| Night { chance: night.chance.max(1.0), ..night };
        let nights = if in_it {
            nights.kinds().fold(ByKind::default(), |all, (kind, night)| all.and(kind, sure(night)))
        } else {
            his_own(nights, sport)
        };
        let to_start = |(kind, part): &(usize, Part)| {
            game.status == GameStatus::Scheduled && part.chance >= HIS && nights.in_kind(*kind).is_some()
        };
        Some(Holds { nights, start: start.filter(to_start) })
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

    /// The kind of player he is worth the most as, on a day of his.
    pub fn kind(&self) -> Option<usize> {
        self.nights.best().map(|(kind, _)| kind)
    }

    /// The games he is expected to play there.
    pub fn games(&self, kind: Option<usize>) -> f64 {
        self.night(kind).map_or(0.0, |night| night.chance)
    }

    /// The start he may make there.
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
    /// None in a sport with one kind of player, or for a league whose scoring isn't said.
    pub fn of(
        source: &WeekSource,
        scoring: impl FnOnce() -> Option<Scoring>,
        model: &'a dyn Source,
    ) -> Option<DayWorth<'a>> {
        let scoring = source.sport.slots().split().then(scoring)??;
        let days = source.days.iter().map(|d| d.on()).collect();
        Some(DayWorth { prices: Prices::under(model, &scoring), sport: source.sport, days })
    }

    /// What the days still to play hold for a player, a game a day. One the model doesn't know, and one the asker has
    /// spoken for, is left as he is.
    pub fn lay_over(&self, id: Option<i64>, games: &mut [Option<DayGame>]) {
        let Some((id, his)) = id.zip(self.prices.player(id)) else { return };
        for (game, day) in games.iter_mut().zip(&self.days) {
            let (Some(game), Some(day)) = (game, *day) else { continue };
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
    /// that day's lineup is for, and there he makes it whatever comes. One who isn't lined up yet makes it only where
    /// it adds something, in one of `slots`.
    pub fn of(id: i64, day: usize, on: NaiveDate, game: &DayGame, seat: Option<usize>, slots: &[i64]) -> Option<Turn> {
        let holds = game.holds.filter(|_| game.status == GameStatus::Scheduled && !game.out)?;
        let (kind, part) = holds.start.filter(|(kind, _)| seat.is_none_or(|seat| seat == *kind))?;
        let lined_up = seat.is_some();
        let night = holds.nights.in_kind(kind)?.expected();
        let instead = holds.nights.kinds().find(|(k, n)| *k != kind && n.expected() > 0.0);
        let value = if lined_up { part.share * night } else { StartDay { part, instead }.gain(night) };
        let start = Start { day: on, value, chance: part.chance, fixed: lined_up };
        let slots = slots.iter().copied().collect();
        (lined_up || value >= 0.0).then(|| Turn { id, day, start, mostly: part.mostly(), slots })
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
}

impl Lined {
    /// `turns` are all lined up. `limit`: the league's, if it has one, and the day what was used today counts on.
    pub fn of(turns: Vec<Turn>, limit: Option<(&Limit, NaiveDate)>) -> Lined {
        let made = limit.map(|(limit, today)| counted(&turns, &[], limit, today)).unwrap_or_default();
        Lined { turns, made }
    }

    /// How much of what he adds that day in a slot for a kind of player still counts.
    pub fn share(&self, id: i64, day: usize, game: &DayGame, kind: Option<usize>) -> f64 {
        let part = game.holds.and_then(|holds| holds.start(kind));
        part.zip(self.made.get(&(id, day))).map_or(1.0, |(part, made)| part.counted(*made))
    }

    /// He is there to start, and the limit is used up by then, more likely than not.
    pub fn too_late(&self, id: i64, day: usize) -> bool {
        let here = |t: &&Turn| t.id == id && t.day == day && t.mostly;
        self.made.get(&(id, day)).is_some_and(|made| *made < KEPT) && self.turns.iter().any(|t| here(&t))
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

/// He, for a day's best lineup: what he is worth as the kind of player he is worth the most as, in that kind's slots.
/// None when he rests or would cost his team points.
pub fn candidate(
    p: &SourcePlayer,
    day: usize,
    eligible: Vec<i64>,
    stands: Stands,
    sport: Sport,
) -> Option<PlanCandidate> {
    let Some(holds) = p.games.get(day).and_then(Option::as_ref).and_then(|g| g.holds) else {
        return (!costs_on(p, day)).then(|| PlanCandidate { id: p.id, avg: avg_on(p, day), eligible });
    };
    let starts = holds.start.filter(|(_, part)| stands.saved && part.mostly()).map(|(kind, _)| kind);
    let kinds = holds.nights.kinds().filter(|(kind, _)| Some(*kind) != starts);
    let (kind, night) = kinds.fold(ByKind::default(), |all, (kind, night)| all.and(kind, night)).best()?;
    let table = sport.slots();
    let eligible = eligible.into_iter().filter(|slot| table.player_kind(*slot) == kind).collect();
    let stays = if stands.starts { SWAP } else { 0.0 };
    (night.expected() >= 0.0).then(|| PlanCandidate { id: p.id, avg: night.expected() + stays, eligible })
}
