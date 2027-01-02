//! A team's week with everything the user has staged on it: the lineups that leaves each day, who is gone
//! by then, when an add made now counts, and the projected week of any version of it.
//!
//! The Week desk's answers (`view`, `pool`) and its presses (`choices`) all read this one state. Every
//! gain is the projected week with a move less the week without it, from the same grid the desk draws.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use schemars::JsonSchema;
use serde::Deserialize;
use sport::{PositionWeights, Scoring, Source, Sport};

use super::autoslot::{held_moves, lineups_sent, starts_kept, whole_lineup, Carry, Lineup};
use super::choices::{AddPick, Choices};
use super::lanes::Lane;
use super::market::{incoming, FreeAgent, TeamGame};
use super::race::Snapshot;
use super::today::Row;
use crate::adds::Acquisitions;
use crate::lineup_rules::{moves, slot_capacity, Move};
use crate::pickup_timing::{adds_count_from, first_tip, without_games};
use crate::roster_rules::{drop_refusal, roster_room, Drop, Holds, Named, Pending};
use crate::scoring::scoring_for;
use crate::valuation::Category;
use crate::week::board::{normalize, slot_of, LineupPlayer, LineupState, Staged};
use crate::week::facts::Facts;
use crate::week::grid::{
    build_week_grid, default_view_day, week_finish, week_roster, DailyLineups, DayBoard, Finish, GridInput, Incoming,
    Leave, Mode, SeatGroup, Takes, WeekGrid,
};
use crate::week::source::{source_from_facts, DayGame, DayKind, GameStatus, SourcePlayer, WeekDay, WeekSource};
use crate::week::worth::DayWorth;
use crate::week::{without_dropped, BAD};

/// What the desk reads beside the week's own facts.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DeskFacts {
    /// The time now, Eastern: after today's first tip an add made now counts from tomorrow.
    pub now: Option<NaiveDateTime>,
    /// A week opened after it ended: nothing moves, and its race is what it finished at.
    pub finished: bool,
    /// The sample desk: nothing it stages is ever sent, so ESPN's own gates don't hold it.
    pub sample: bool,
    /// The free agents the choices and the look name, and the open lanes' projections.
    pub free_agents: Vec<FreeAgent>,
    /// Each named free agent's team's games, by team, for who he plays.
    pub schedules: HashMap<String, Vec<TeamGame>>,
    /// The team's open stream lanes, and its pickups still to be made.
    pub lanes: Vec<Lane>,
    pub pickups: Vec<Pending>,
    /// The players the user protected.
    pub protected: BTreeSet<i64>,
    /// The league's add limits and what the team has used of them.
    pub adds: Option<Acquisitions>,
    /// Today's moves, as the backend suggests them.
    pub moves: Vec<Row>,
    /// The matchup's stored scores, one a morning.
    pub history: Vec<Snapshot>,
    /// A category league's categories, with what each rate is made of: what a day and the week come to is
    /// worked out stat by stat from them. Without them only his value is shown.
    pub categories: Vec<Category>,
    /// A points league's weights by the sport's stat keys, and those of one position only: what a day holds for a
    /// player is priced with them, in a sport whose players take turns (`week::worth`).
    pub weights: BTreeMap<String, f64>,
    pub position_weights: PositionWeights,
}

impl DeskFacts {
    /// The league's scoring as the sport's model prices it; None when it isn't said, or is one no league has.
    pub fn scoring(&self, sport: Sport, model: &dyn Source) -> Option<Scoring> {
        let categories = Some(self.categories.as_slice()).filter(|c| !c.is_empty());
        if categories.is_none() && self.weights.is_empty() && self.position_weights.is_empty() {
            return None;
        }
        scoring_for(sport, &self.weights, &self.position_weights, categories, Some(model), BAD).ok()
    }
}

/// One team's week with the user's choices on it.
pub struct Desk<'a> {
    pub facts: &'a DeskFacts,
    pub source: WeekSource,
    /// What the days hold for whoever joins, where that is laid over the roster's too.
    worth: Option<DayWorth<'a>>,
    pub choices: Choices,
    /// Each day's board as ESPN holds it.
    pub raw: &'a [Option<LineupState>],
    pub today: Option<usize>,
    first_open: usize,
    /// The first day an add made now counts, once that is no longer today.
    pub adds_from: Option<usize>,
    /// The first day a drop made now is gone.
    pub drops_from: Option<usize>,
    /// The staged drop an add into an open spot rides on: the roster is full without it, so they go to
    /// ESPN as one.
    pub paired: Option<i64>,
    pub leaves: Vec<Leave>,
    /// Each day's board without the players gone by then: what lineup moves are staged on.
    pub boards: Vec<Option<LineupState>>,
    staging: Vec<Staged>,
    /// Each day's lineup on ESPN just before its send, the days before it sent, and as its send leaves it.
    sent: Vec<Option<(Lineup, Lineup)>>,
    names: HashMap<i64, String>,
}

/// How a scheduled pickup joins the lineup of his day.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seated {
    /// The lineup is full, and he can start all the same: the user says whether he does.
    pub choice: bool,
    /// The starter with no game who sits if he does; none when others only shift to make room.
    pub over: Option<i64>,
    /// He is on the bench.
    pub benched: bool,
}

/// One version of the week to work out: the desk's own, with something in it changed.
#[derive(Clone, Copy)]
struct Version<'v> {
    boards: &'v [Option<LineupState>],
    staging: &'v [Staged],
    leaves: &'v [Leave],
    incoming: &'v [Incoming],
    held: &'v HashSet<usize>,
    mode: Mode,
}

impl<'a> Desk<'a> {
    pub fn new(week: &'a Facts, facts: &'a DeskFacts, choices: Choices) -> Desk<'a> {
        Desk::modeled(week, facts, choices, None)
    }

    /// With the sport's `model`, each game to come holds what it says (`week::worth`): both rosters' and a pickup's,
    /// so that the desk, a pickup's gain and the market go by the same.
    pub fn modeled(week: &'a Facts, facts: &'a DeskFacts, choices: Choices, model: Option<&'a dyn Source>) -> Desk<'a> {
        let raw = week.boards.as_deref().unwrap_or_default();
        let source = source_from_facts(week, anchor(raw, week.today_day), week.boards.as_deref());
        let mut source = source.with_rates(&facts.categories);
        let worth = model.and_then(|m| DayWorth::of(&source, || facts.scoring(source.sport, m), m));
        if let Some(worth) = &worth {
            source.each_games(|id, games| worth.lay_over(id, games));
        }
        Desk::on(source, worth, raw, week.today_day, facts, choices)
    }

    /// The same week with other choices.
    pub fn with(self, choices: Choices) -> Desk<'a> {
        Desk::on(self.source, self.worth, self.raw, self.today, self.facts, choices)
    }

    fn on(
        source: WeekSource,
        worth: Option<DayWorth<'a>>,
        raw: &'a [Option<LineupState>],
        today: Option<usize>,
        facts: &'a DeskFacts,
        mut choices: Choices,
    ) -> Desk<'a> {
        let first_open = source.days.iter().position(|d| d.kind != DayKind::Past).unwrap_or(source.days.len());
        let adds_from = adds_from(&source, anchor(raw, today), facts.now);
        let drops_from = adds_from.or(today);
        // A day already played, or not read, holds no plan.
        choices.held.retain(|&d| d >= first_open && raw.get(d).is_some_and(Option::is_some));

        let joins = today_of(raw, today).map(|b| tomorrow_of(raw, today, adds_from).unwrap_or(b));
        let paired = paired_drop(&choices, joins);
        let paired_from = choices.add.and_then(|a| a.from).or(drops_from);
        let leave = |&id: &i64| {
            let from = if Some(id) == paired { paired_from } else { drops_from }?;
            Some(Leave { id, from: gone_from(raw, today, id, from) })
        };
        let leaves: Vec<Leave> = choices.drops.iter().filter_map(leave).collect();
        let boards = without_dropped(raw, &leaves);
        let staging = staging_on(&boards, &choices.staged);
        let names = week_roster(&source).into_iter().map(|p| (p.id, p.name.clone())).collect();
        let mut desk = Desk {
            facts,
            source,
            worth,
            choices,
            raw,
            today,
            first_open,
            adds_from,
            drops_from,
            paired,
            leaves,
            boards,
            staging,
            sent: Vec::new(),
            names,
        };
        desk.settle();
        desk
    }

    /// Which days are held, once the boards or the choices are new.
    fn settle(&mut self) {
        self.sent = lineups_sent(&self.carry());
        self.give_back();
        self.release_held();
        for day in self.first_open..self.boards.len() {
            self.hold_shown(day);
        }
        self.keep_ir();
    }

    /// Writes the IR moves of the days before into the plan of each held day after them, and remembers the places
    /// it had. Once those moves are sent nothing else says that the plan was made before them, and it would take
    /// them back.
    fn keep_ir(&mut self) {
        for &day in &self.choices.held {
            let (Some(b), Some(Some((_, sent)))) = (self.boards[day].as_ref(), self.sent.get(day)) else { continue };
            let plan = self.choices.staged.entry(day).or_default();
            for p in &b.players {
                let (planned, slot) = (slot_of(p, plan), slot_of(p, sent));
                if planned != slot {
                    self.choices.before_ir.entry(day).or_default().insert(p.player_id, planned);
                    plan.insert(p.player_id, slot);
                }
            }
            self.staging[day] = normalize(b, plan);
        }
    }

    /// Whom an earlier day's IR move no longer puts on IR, or off it, has the place back that a held day's plan had
    /// for him (`places_back`). Once ESPN has the move there is nothing to give back.
    fn give_back(&mut self) {
        let held = &self.choices.held;
        self.choices.before_ir.retain(|day, _| held.contains(day));
        for day in self.choices.before_ir.keys().copied().collect::<Vec<_>>() {
            let (Some(b), Some(Some((_, sent)))) = (self.boards[day].as_ref(), self.sent.get(day)) else { continue };
            let set = self.ir_set_before(day);
            // In the plan they may still have a spot
            let to_ir = |p: &&LineupPlayer| set.contains(&p.player_id) && slot_of(p, sent) == b.sport.slots().ir();
            let gone: HashSet<i64> = b.players.iter().filter(to_ir).map(|p| p.player_id).collect();
            let Some(mut places) = self.choices.before_ir.remove(&day) else { continue };
            let Some(plan) = self.choices.staged.get_mut(&day) else { continue };
            if places_back(b, plan, &mut places, &set, &gone) {
                self.staging[day] = normalize(b, plan);
                self.sent = lineups_sent(&self.carry());
            }
            if !places.is_empty() {
                self.choices.before_ir.insert(day, places);
            }
        }
    }

    /// A day with moves of its own shows the lineup they make on ESPN's, and an earlier day's edit made
    /// since doesn't change it. The send would carry that edit into the day, so the day is held.
    fn hold_shown(&mut self, day: usize) {
        if self.choices.held.contains(&day) || self.staging[day].is_empty() || !self.carried_into(day) {
            return;
        }
        let Some(whole) = self.board(day).map(|b| whole_lineup(b, &self.staging[day])) else { return };
        self.choices.staged.insert(day, whole);
        self.choices.held.insert(day);
        self.sent = lineups_sent(&self.carry());
    }

    /// A held day is done once ESPN has its lineup and no day before it waits to be sent: until then an
    /// earlier day's edit would still carry over it.
    fn release_held(&mut self) {
        let waits = |&day: &usize| !self.day_moves(day).is_empty();
        let first = (0..self.boards.len()).find(waits).unwrap_or(usize::MAX);
        let done: Vec<usize> =
            self.choices.held.iter().copied().filter(|&d| d < first && self.staging[d].is_empty()).collect();
        for day in done {
            self.choices.let_go(day);
        }
    }

    pub fn board(&self, day: usize) -> Option<&LineupState> {
        self.boards.get(day).and_then(Option::as_ref)
    }

    pub fn today_board(&self) -> Option<(usize, &LineupState)> {
        self.today.and_then(|t| Some((t, self.board(t)?)))
    }

    /// Today's board as ESPN holds it: what an add or a drop made now is checked against.
    pub fn espn_today(&self) -> Option<&'a LineupState> {
        today_of(self.raw, self.today)
    }

    /// Tomorrow's board as ESPN holds it, once an add or a drop made now counts from there.
    pub fn tomorrow(&self) -> Option<&'a LineupState> {
        tomorrow_of(self.raw, self.today, self.adds_from)
    }

    /// A day's staged moves, only those that still differ from its board.
    pub fn staging(&self, day: usize) -> &Staged {
        &self.staging[day]
    }

    pub fn carry(&self) -> Carry<'_> {
        Carry {
            boards: &self.boards,
            staged: &self.choices.staged,
            held: &self.choices.held,
            today: self.today,
            first_open: self.first_open,
            leaves: &self.leaves,
        }
    }

    /// A day's lineup on ESPN when a send gets to it: an earlier day's edit carried in, or its own.
    pub fn before(&self, day: usize) -> Option<&Lineup> {
        self.sent.get(day)?.as_ref().map(|(before, _)| before)
    }

    /// Who an earlier day's staged move has on IR on a day, or off it. That day can't have him otherwise.
    pub fn ir_set_before(&self, day: usize) -> HashSet<i64> {
        let (Some(b), Some(before)) = (self.board(day), self.before(day)) else { return HashSet::new() };
        let of_ir = |m: &Move| m.is_of_ir(b.sport);
        moves(b, before).iter().filter(|m| of_ir(m)).map(|m| m.player_id).collect()
    }

    /// Whether an earlier day's staged edit carries into a day.
    pub fn carried_into(&self, day: usize) -> bool {
        let differs = |b: &LineupState| self.before(day).is_some_and(|before| !normalize(b, before).is_empty());
        self.board(day).is_some_and(differs)
    }

    /// The lineup a day shows, as staging on its board: its own staged moves, else what is carried in.
    pub fn shown(&self, day: usize) -> Staged {
        if self.choices.held.contains(&day) || !self.staging[day].is_empty() {
            return self.staging[day].clone();
        }
        self.board(day).zip(self.before(day)).map(|(b, before)| normalize(b, before)).unwrap_or_default()
    }

    /// Whether a move to or from IR made on this day counts from the next: it is today, and games have started.
    pub fn ir_from_tomorrow(&self, day: usize) -> bool {
        self.today == Some(day) && self.adds_from.is_some_and(|from| from > day)
    }

    /// The moves a day has to send. A held day's are made on the lineup carried into it, so it can have
    /// some with nothing staged.
    pub fn day_moves(&self, day: usize) -> Vec<Move> {
        let Some(b) = self.board(day) else { return Vec::new() };
        if self.choices.held.contains(&day) {
            held_moves(b, self.before(day), &self.staging[day])
        } else {
            moves(b, &self.staging[day])
        }
    }

    /// The starts of the days left that are better left to others, under the league's limit, for a press that plans
    /// `days`. `filled`: today's lineup as that press leaves it. Today and the days you have set yourself stand as they
    /// are; a day nobody has touched is still to be planned, so its starts are there to be made.
    pub fn starts_kept(&self, days: &[usize], filled: Option<&Staged>) -> HashSet<(i64, usize)> {
        let yours = |day: &usize| self.choices.held.contains(day) || !self.staging[*day].is_empty();
        let stands = |day: &usize| Some(*day) == self.today || (yours(day) && !days.contains(day));
        let mut set: HashMap<usize, Staged> =
            (self.first_open..self.boards.len()).filter(stands).map(|day| (day, self.shown(day))).collect();
        if let Some((today, filled)) = self.today.filter(|today| days.contains(today)).zip(filled) {
            set.insert(today, filled.clone());
        }
        starts_kept(&self.boards, &self.source, self.first_open, |day| self.before(day), &set)
    }

    pub fn name(&self, id: i64) -> String {
        self.names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"))
    }

    pub fn named(&self, id: i64) -> Named {
        Named { id, name: self.name(id) }
    }

    pub fn free_agent(&self, id: i64) -> Option<&'a FreeAgent> {
        self.facts.free_agents.iter().find(|f| f.player_id == id)
    }

    // ---- the week, and what changes it ----

    fn version<'v>(&'v self, held: &'v HashSet<usize>) -> Version<'v> {
        let Desk { boards, staging, leaves, .. } = self;
        Version { boards, staging, leaves, incoming: &[], held, mode: self.choices.mode }
    }

    pub fn held(&self) -> HashSet<usize> {
        self.choices.held.iter().copied().collect()
    }

    /// The grid's question for a version of the week, asked of `of`.
    fn ask<T>(&self, v: Version, of: impl Fn(&GridInput) -> T) -> T {
        let mut day_boards: Vec<Option<DayBoard>> = Vec::with_capacity(v.boards.len());
        for (day, (board, all)) in v.boards.iter().zip(v.staging).enumerate() {
            day_boards.push(board.as_ref().map(|board| {
                let mut staged = all.clone();
                if !self.ir_from_tomorrow(day) {
                    return DayBoard { board, staged, carries: None };
                }
                let of_ir = moves(board, all).into_iter().filter(|m| m.is_of_ir(board.sport));
                for m in of_ir {
                    staged.remove(&m.player_id);
                }
                DayBoard { board, staged, carries: Some(all.clone()) }
            }));
        }
        let none = Staged::new();
        of(&GridInput {
            source: &self.source,
            board: anchor(v.boards, self.today),
            staged: self.today.and_then(|t| Some(&day_boards.get(t)?.as_ref()?.staged)).unwrap_or(&none),
            day_boards: &day_boards,
            incoming: v.incoming,
            dropping: v.leaves,
            view_day: self.choices.view_day.unwrap_or_else(|| default_view_day(&self.source)),
            mode: v.mode,
            held: v.held,
        })
    }

    fn grid(&self, v: Version) -> WeekGrid {
        self.ask(v, build_week_grid)
    }

    fn finish(&self, v: Version) -> Finish {
        self.ask(v, week_finish)
    }

    /// A drop of his made at `from`.
    pub fn leave(&self, id: i64, from: usize) -> Leave {
        Leave { id, from: gone_from(self.raw, self.today, id, from) }
    }

    /// The projected week with these drops, staging and pickup.
    pub fn week_with(&self, leaves: &[Leave], staged: &BTreeMap<usize, Staged>, coming: &[Incoming]) -> f64 {
        let boards = without_dropped(self.raw, leaves);
        let staging = staging_on(&boards, staged);
        let held = self.held();
        let v = Version { boards: &boards, staging: &staging, leaves, incoming: coming, ..self.version(&held) };
        self.finish(v).week
    }

    /// The projected week with one day's staging changed.
    pub fn week_with_day(&self, day: usize, staged: &Staged, held: &HashSet<usize>) -> f64 {
        let mut staging = self.staging.clone();
        staging[day] = staged.clone();
        self.finish(Version { staging: &staging, ..self.version(held) }).week
    }

    /// A free agent as the grid seats him: made now, he counts from the day an add made now does, and never
    /// before the player he replaces can leave. Scheduled, he is seated as the pickup will seat him.
    pub fn coming(&self, fa: &FreeAgent, drop: Option<i64>, from: Option<usize>) -> Incoming {
        let stays = drop.is_some_and(|id| self.locked_in().contains(&id));
        let free = self.today.filter(|_| stays).map(|today| today + 1);
        let takes = if from.is_some() { Takes::Idle } else { Takes::Best };
        let from = from.or(self.adds_from).max(free);
        let games = self.facts.schedules.get(&fa.team).map(Vec::as_slice).unwrap_or_default();
        incoming(self.joining(fa.on_grid(self.source.sport, &self.source.days, games, from)), drop, from, takes)
    }

    /// Whoever joins, with what each day holds for him as the roster has it.
    pub fn joining(&self, mut player: SourcePlayer) -> SourcePlayer {
        self.worth.iter().for_each(|worth| worth.lay_over(player.nba_id, &mut player.games));
        player
    }

    /// A picked free agent as the grid seats him: `coming`, or kept to the bench.
    pub fn picked(&self, fa: &FreeAgent, pick: AddPick) -> Incoming {
        let coming = self.coming(fa, pick.drop, pick.from);
        let takes = if pick.from.is_some() && pick.bench { Takes::Open } else { coming.takes };
        Incoming { takes, ..coming }
    }

    /// How a pickup is seated on the day it is scheduled for, in the lineup as set. One made now is the
    /// user's to seat.
    pub fn seated(&self, fa: &FreeAgent, pick: AddPick) -> Seated {
        let Some(day) = pick.from else { return Seated::default() };
        let held = self.held();
        let lineup = |bench: bool| {
            let coming = [self.picked(fa, AddPick { bench, ..pick })];
            self.grid(Version { incoming: &coming, mode: Mode::Espn, ..self.version(&held) }).lineups
        };
        // Who sits on the bench of his day: each player, and whether he is the free agent.
        let bench = |lineups: &DailyLineups| -> HashSet<(i64, bool)> {
            let seats = lineups.slots.iter().zip(lineups.seats.get(day).into_iter().flatten());
            let benched =
                seats.filter(|(slot, _)| slot.group == SeatGroup::Bench).filter_map(|(_, seat)| seat.as_ref());
            benched.map(|s| (s.player_id, s.incoming)).collect()
        };
        let (left, started) = (bench(&lineup(true)), bench(&lineup(false)));
        let him = (fa.player_id, true);
        Seated {
            choice: left.contains(&him) && !started.contains(&him),
            over: started.difference(&left).map(|(id, _)| *id).min(),
            benched: if pick.bench { &left } else { &started }.contains(&him),
        }
    }

    /// The week with these free agents on it.
    pub fn grid_with(&self, coming: &[Incoming]) -> WeekGrid {
        self.grid(Version { incoming: coming, ..self.version(&self.held()) })
    }

    /// Where the week finishes with these free agents on it (none: as the desk has it staged).
    pub fn finish_with(&self, coming: &[Incoming]) -> Finish {
        self.finish(Version { incoming: coming, ..self.version(&self.held()) })
    }

    /// Where the week finishes with every day's best lineup.
    pub fn at_best(&self) -> f64 {
        self.finish(Version { mode: Mode::Best, ..self.version(&self.held()) }).week
    }

    /// The week as the desk has it staged, with no preview.
    pub fn base(&self) -> WeekGrid {
        self.grid(self.version(&self.held()))
    }

    /// The week as ESPN holds it.
    pub fn unstaged(&self) -> WeekGrid {
        let staging = vec![Staged::new(); self.raw.len()];
        let held = HashSet::new();
        self.grid(Version { boards: self.raw, staging: &staging, leaves: &[], ..self.version(&held) })
    }

    // ---- what can't be done ----

    pub fn holds(&self) -> Holds {
        let day = |d: Option<&WeekDay>| d.and_then(|d| d.date.parse::<NaiveDate>().ok());
        Holds {
            protected: self.facts.protected.clone(),
            lane_holders: self
                .facts
                .lanes
                .iter()
                .filter(|l| l.status == "active")
                .map(|l| l.holder.player_id)
                .collect(),
            pending: self.facts.pickups.clone(),
            week: day(self.source.days.first()).zip(day(self.source.days.last())),
        }
    }

    /// Why a player can't be dropped now; none when he can.
    pub fn drop_refusal(&self, id: i64) -> Option<String> {
        let ask = Drop {
            player: &self.named(id),
            board: self.espn_today(),
            after_tip: self.adds_from.is_some(),
            tomorrow: self.tomorrow(),
            in_staged_add: self.choices.add.is_some_and(|a| a.drop == Some(id)),
            sample: self.facts.sample,
        };
        drop_refusal(&ask, &self.holds())
    }

    /// Why ESPN doesn't take a day's moves yet, when one of them is to or from IR: it takes none in a later
    /// day's lineup. Made once a day's games have started, it counts from the next day, which is as early as
    /// one can be made. None for a day it can be made for now, and for the sample.
    pub fn ir_waits(&self, day: usize, moves: &[Move]) -> Option<String> {
        let WeekDay { dow, date, kind, .. } = self.source.days.get(day)?;
        let sport = self.source.sport;
        let open = *kind != DayKind::Future || self.adds_from == Some(day) || self.facts.sample;
        if open || sport.days_per_period() > 1 || !moves.iter().any(|m| m.is_of_ir(sport)) {
            return None;
        }
        let eve = date.parse::<NaiveDate>().ok()?.pred_opt()?;
        // A week to come starts tomorrow or later, and has no board of today's to say whether its games have
        // started. The server looks before it sends.
        let espn_day = |now: NaiveDateTime| (now - Duration::hours(3)).date();
        if self.today.is_none() && self.facts.now.is_none_or(|now| espn_day(now) == eve) {
            return None;
        }
        let before = day.checked_sub(1);
        if before.and_then(|d| self.raw.get(d)?.as_ref()).is_some_and(|b| without_games(b, &eve.to_string())) {
            return Some(format!("ESPN takes an IR move for {dow} only on that day"));
        }
        let whose =
            if self.today.is_some() && before == self.today { "today".into() } else { eve.format("%a").to_string() };
        Some(format!("ESPN takes no IR move for {dow} until {whose}'s games have started"))
    }

    /// The players a drop would be refused for whatever the day: a stream lane's holder, and one leaving
    /// for a pickup already scheduled.
    pub fn held_players(&self) -> BTreeSet<i64> {
        let holds = self.holds();
        holds.lane_holders.iter().copied().chain(holds.pending.iter().filter_map(|p| p.drop)).collect()
    }

    /// The players whose games have begun, where one lineup covers a week: ESPN lets none of them go before the
    /// week is over. A day's lineup is over by morning, and whoever played in it leaves then.
    pub fn locked_in(&self) -> Vec<i64> {
        let board = self.espn_today().filter(|b| b.sport.days_per_period() > 1);
        board.map(|b| b.players.iter().filter(|p| p.locked).map(|p| p.player_id).collect()).unwrap_or_default()
    }

    /// Open roster spots once every staged drop is made.
    pub fn room(&self) -> i64 {
        let today = || self.espn_today().or(anchor(&self.boards, self.today));
        let Some(b) = self.tomorrow().or_else(today) else { return 0 };
        let mut b = b.clone();
        b.players.retain(|p| !self.choices.drops.contains(&p.player_id));
        roster_room(&b)
    }
}

/// Gives the players in `places` theirs back in a day's plan, but for those in `set`, whom an IR move still puts
/// elsewhere. Where a place is taken by now he has his own on ESPN, else the bench, and waits: he has it once the IR
/// move that filled it is taken back too, and not because it is empty for another reason. `gone`: whom an IR move
/// takes to IR. Whether the plan changed; `places` keeps who waits.
fn places_back(
    b: &LineupState,
    plan: &mut Staged,
    places: &mut Staged,
    set: &HashSet<i64>,
    gone: &HashSet<i64>,
) -> bool {
    let (ir, bench) = (b.sport.slots().ir(), b.sport.slots().bench());
    let holders = |plan: &Staged, slot: i64, but: i64| -> Vec<i64> {
        let others = b.players.iter().filter(|h| h.player_id != but && !gone.contains(&h.player_id));
        others.filter(|h| slot_of(h, plan) == slot).map(|h| h.player_id).collect()
    };
    let free = |plan: &Staged, slot: i64, id: i64| {
        slot == ir || (holders(plan, slot, id).len() as i64) < slot_capacity(b, slot)
    };
    let (mut back, mut waiting) = (Vec::new(), Vec::new());
    for p in b.players.iter().filter(|p| !set.contains(&p.player_id)) {
        let Some(place) = places.remove(&p.player_id) else { continue };
        let (own, at) = (p.lineup_slot_id, slot_of(p, plan));
        // Where it was an IR move of his it is on ESPN by now
        if (place == ir) != (own == ir) {
            continue;
        }
        if (at == ir) != (own == ir) {
            back.push((p, place));
        } else {
            waiting.push((p, place));
        }
    }
    places.retain(|id, _| set.contains(id));
    // Who goes back to IR leaves his spot to another
    back.sort_by_key(|(_, place)| *place != ir);
    let mut freed: Vec<i64> = back.iter().map(|(p, _)| slot_of(p, plan)).collect();
    let changed = !back.is_empty();
    let mut wait = |plan: &Staged, id: i64, place: i64| {
        // Its holder is there by an IR move that can still be taken back
        if holders(plan, place, id).iter().any(|h| places.contains_key(h)) {
            places.insert(id, place);
        }
    };
    for (p, place) in back {
        let to = [place, p.lineup_slot_id].into_iter().find(|slot| free(plan, *slot, p.player_id)).unwrap_or(bench);
        plan.insert(p.player_id, to);
        if to != place {
            wait(plan, p.player_id, place);
        }
    }
    for (p, place) in waiting {
        match freed.iter().position(|slot| *slot == place) {
            Some(spot) if free(plan, place, p.player_id) => {
                freed.remove(spot);
                plan.insert(p.player_id, place);
            }
            _ => wait(plan, p.player_id, place),
        }
    }
    changed
}

/// Today's board as ESPN holds it.
fn today_of(boards: &[Option<LineupState>], today: Option<usize>) -> Option<&LineupState> {
    today.and_then(|t| boards.get(t)).and_then(Option::as_ref)
}

/// Today's board, else the first day read: the slots and who may fill them.
pub fn anchor(boards: &[Option<LineupState>], today: Option<usize>) -> Option<&LineupState> {
    today_of(boards, today).or_else(|| boards.iter().flatten().next())
}

fn staging_on(boards: &[Option<LineupState>], staged: &BTreeMap<usize, Staged>) -> Vec<Staged> {
    let none = Staged::new();
    let day = |(i, b): (usize, &Option<LineupState>)| {
        b.as_ref().map(|b| normalize(b, staged.get(&i).unwrap_or(&none))).unwrap_or_default()
    };
    boards.iter().enumerate().map(day).collect()
}

/// The board of the day adds count from, when that isn't today. A week read before ESPN's day turned still
/// calls the day it turned to tomorrow.
fn tomorrow_of(boards: &[Option<LineupState>], today: Option<usize>, from: Option<usize>) -> Option<&LineupState> {
    from.filter(|_| from != today).and_then(|d| boards.get(d)?.as_ref())
}

/// The first day an add made now counts, once today's first tip has passed or a game of either roster
/// has started. None while today still counts. Where a lineup covers a week the week always counts: ESPN
/// locks its players one by one, each at his own game, and one whose game has begun has none left in it
/// (`FreeAgent::on_grid`).
fn adds_from(source: &WeekSource, board: Option<&LineupState>, now: Option<NaiveDateTime>) -> Option<usize> {
    if source.sport.days_per_period() > 1 {
        return None;
    }
    let today = source.today_index?;
    let underway =
        |g: Option<&Option<DayGame>>| g.and_then(Option::as_ref).is_some_and(|g| g.status != GameStatus::Scheduled);
    let started = board.is_some_and(|b| b.players.iter().any(|p| p.game_started))
        || source.mine.iter().any(|p| underway(p.games.get(today)))
        || source.opponents.iter().any(|p| underway(p.games.get(today)));
    let date = source.days.get(today).and_then(|d| d.date.parse().ok());
    let tip = board.zip(date).and_then(|(b, day)| first_tip(b, day));
    adds_count_from(today, tip, now.unwrap_or(NaiveDateTime::MIN), started)
}

/// From when a player dropped at `from` is gone: one whose game of that day has begun is his team's to the end
/// of it, as ESPN locks him.
fn gone_from(boards: &[Option<LineupState>], today: Option<usize>, id: i64, from: usize) -> usize {
    let begun = |b: &LineupState| b.players.iter().any(|p| p.player_id == id && p.game_started);
    from + usize::from(today == Some(from) && today_of(boards, today).is_some_and(begun))
}

/// The staged drop an add into an open spot needs, with the roster it joins full: the first of someone on
/// it (a player on IR frees no spot).
fn paired_drop(choices: &Choices, joins: Option<&LineupState>) -> Option<i64> {
    let board = joins.filter(|b| choices.add.is_some_and(|a| a.drop.is_none()) && roster_room(b) == 0)?;
    let ir = board.sport.slots().ir();
    let frees = |id: i64| board.players.iter().any(|p| p.player_id == id && p.lineup_slot_id != ir);
    choices.drops.iter().copied().find(|&id| frees(id))
}
