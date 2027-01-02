//! A pickup scheduled for a later day, started over a starter with no game (or left on the bench): what the
//! desk and the terminal say he will do, on the weeks of the plans' fixture, held to the plan the backend
//! seats him with once he is made (`day::plan_reaction`).

mod answers;

use std::collections::BTreeMap;

use chrono::NaiveDate;
use fantasy::day::{self, DayPlayer, DayRequest, ReactionAsk, Rules, Statuses};
use fantasy::desk::choices::{Act, AddPick, Choices};
use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::{Desk, DeskFacts};
use fantasy::desk::view::{schedulable, view, DeskRequest, TrayAdd};
use fantasy::terminal::plans::{self, PlanAsk, PlanOp, PlanRequest, Write};
use fantasy::week::board::LineupPlayer;
use fantasy::week::facts::Facts;
use fantasy::week::grid::week_roster;
use fantasy::week::source::{avg_on, SourcePlayer};
use serde::Deserialize;
use sport::{PositionWeights, Sport};

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    pool: Vec<FreeAgent>,
}

/// One pickup scheduled on one week.
struct Pickup<'c> {
    case: &'c Case,
    fa: &'c FreeAgent,
    drop: i64,
    day: usize,
}

fn cases() -> Vec<Case> {
    answers::cases("PLAN_PARITY", "plan_parity.json.gz")
}

/// Every pickup worth a look: a few of the free agents who play a later day, each in place of a few players.
fn pickups(cases: &[Case]) -> impl Iterator<Item = Pickup<'_>> {
    cases.iter().flat_map(|case| {
        let desk = Desk::new(&case.facts, &case.desk, Choices::default());
        let days: Vec<usize> = (0..desk.source.days.len()).filter(|&d| schedulable(&desk, d)).collect();
        let drops: Vec<i64> = desk.source.mine.iter().map(|p| p.id).step_by(3).collect();
        let mut out = Vec::new();
        for day in days {
            let plays = |fa: &&FreeAgent| {
                let him = desk.coming(fa, None, Some(day)).player;
                him.games[day].as_ref().is_some_and(|g| !g.out)
            };
            for fa in case.pool.iter().filter(plays).step_by(3).take(6) {
                out.extend(drops.iter().map(|&drop| Pickup { case, fa, drop, day }));
            }
        }
        out
    })
}

impl Pickup<'_> {
    fn pick(&self, bench: bool) -> AddPick {
        AddPick { player: self.fa.player_id, drop: Some(self.drop), from: Some(self.day), bench, took: None }
    }

    /// The tray's line for him; none when the desk doesn't take the add.
    fn tray(&self, bench: bool) -> Option<TrayAdd> {
        let desk = DeskFacts { free_agents: self.case.pool.clone(), ..self.case.desk.clone() };
        let act = Some(Act::Add { pick: Some(self.pick(bench)) });
        let seen = view(&DeskRequest { week: self.case.facts.clone(), desk, act, ..Default::default() }, None);
        seen.expect("an answer").tray.into_iter().find_map(|t| t.add)
    }

    fn plan(&self, bench: bool) -> Option<(plans::Plan, Write)> {
        let op = PlanOp::Add { fa: self.fa.player_id, drop: Some(self.drop), bench, claim: None };
        let ask = PlanAsk { team: "Paint Beasts".into(), day: Some(self.day), op, tz: None, today: None };
        let (week, desk, pool) = (self.case.facts.clone(), self.case.desk.clone(), self.case.pool.clone());
        let made = plans::answer(&PlanRequest { week, desk, pool, ask }).expect("an answer");
        made.plan.map(|p| *p).zip(made.write)
    }

    /// Who sits for him when the backend seats him: his day's board with him on its bench, the engine asked
    /// for the one chain that starts him. The first is whether he starts.
    fn made(&self, desk: &Desk) -> Option<(bool, Vec<i64>)> {
        let board = desk.board(self.day)?;
        let (slots, on_grid) = (board.sport.slots(), desk.coming(self.fa, Some(self.drop), Some(self.day)).player);
        let roster = week_roster(&desk.source);
        let player = |id: i64, slot_id: i64, eligible: Vec<i64>, p: &SourcePlayer| DayPlayer {
            player_id: id,
            nba_id: None,
            name: p.name.clone(),
            slot_id,
            eligible_slot_ids: eligible,
            has_game: p.games.get(self.day).is_some_and(Option::is_some),
            locked: false,
            injured: false,
            game_note: None,
            status: None,
            verdict: None,
            // A tag counts for nobody who plays that day: the engine's price has his chance to.
            value: avg_on(p, self.day),
        };
        let mut players: Vec<DayPlayer> = Vec::new();
        for b in board.players.iter().filter(|b| b.player_id != self.drop) {
            let p = roster.iter().find(|p| p.id == b.player_id)?;
            players.push(player(b.player_id, b.lineup_slot_id, b.eligible_slot_ids.clone(), p));
        }
        let him = self.fa.player_id;
        players.push(player(him, slots.bench(), on_grid.eligible.clone(), &on_grid));
        let active: Vec<i64> = slots.order().iter().copied().filter(|&s| slots.is_active(s)).collect();
        let req = DayRequest {
            day: NaiveDate::from_ymd_opt(2026, 12, 14)?,
            sport: Sport::default(),
            weights: None,
            position_weights: PositionWeights::new(),
            categories: None,
            rules: Rules {
                active,
                bench: slots.bench(),
                ir: slots.ir(),
                untouchable: vec![],
                out: vec!["OUT".into()],
                ir_statuses: vec!["OUT".into()],
                doubtful: vec![],
            },
            slot_counts: board.slots.iter().map(|s| (s.slot_id, s.count)).collect(),
            players,
            pinned: vec![],
            sitting: vec![],
            limit: None,
            fill: None,
            ir: None,
            reaction: Some(ReactionAsk { trigger_player_id: him, statuses: Statuses::Espn }),
        };
        let moves = day::answer(&req, None).ok()?.reaction?.moves;
        let sat = moves.iter().filter(|m| m.to_slot_id == slots.bench()).map(|m| m.player_id).collect();
        Some((moves.iter().any(|m| m.player_id == him), sat))
    }

    /// Whether his day has an open spot he can play, once the player he replaces is gone.
    fn open(&self, desk: &Desk) -> bool {
        let board = desk.board(self.day).expect("his day's board");
        let eligible = desk.coming(self.fa, Some(self.drop), Some(self.day)).player.eligible;
        let taken = |slot: i64| {
            let there = |p: &&LineupPlayer| p.player_id != self.drop && p.lineup_slot_id == slot;
            board.players.iter().filter(there).count() as i64
        };
        board.slots.iter().any(|s| eligible.contains(&s.slot_id) && s.count > taken(s.slot_id))
    }
}

#[test]
fn he_starts_over_a_starter_with_no_game_or_joins_the_bench_as_the_box_says() {
    let cases = cases();
    let (mut over, mut shifted, mut full, mut open) = (0, 0, 0, 0);
    for p in pickups(&cases) {
        let desk = Desk::new(&p.case.facts, &p.case.desk, Choices::default());
        let Some(board) = desk.board(p.day) else { continue };
        let (Some(ticked), Some(left)) = (p.tray(false), p.tray(true)) else { continue };
        assert_eq!((ticked.choice, &ticked.over), (left.choice, &left.over), "the choice doesn't hang on the box");
        if p.open(&desk) {
            assert!(!ticked.choice && !ticked.benched && !left.benched, "an open spot is his: {ticked:?}");
            open += 1;
            continue;
        }
        assert!(left.benched, "on a full lineup nobody moves for him unless asked");
        assert_eq!(ticked.choice, !ticked.benched);
        if !ticked.choice {
            assert!(ticked.over.is_none());
            full += 1;
            continue;
        }
        assert!(ticked.gain >= left.gain, "starting him costs nothing: {ticked:?} {left:?}");
        let Some(sits) = &ticked.over else {
            shifted += 1;
            continue;
        };
        over += 1;
        let him = week_roster(&desk.source).into_iter().find(|x| x.id == sits.id).expect("a player of yours");
        assert!(him.games[p.day].is_none(), "nobody who plays sits for him");
        let was = board.players.iter().find(|x| x.player_id == sits.id).expect("on the board").lineup_slot_id;
        assert!(board.sport.slots().is_active(was));
    }
    let seen = format!("{over} over a starter, {shifted} by a shift, {full} left on the bench, {open} into a spot");
    assert!(over > 50 && shifted > 10 && full > 10 && open > 50, "{seen}");
}

#[test]
fn the_backend_seats_him_as_the_desk_says() {
    let cases = cases();
    let (mut starts, mut stays) = (0, 0);
    for p in pickups(&cases) {
        let desk = Desk::new(&p.case.facts, &p.case.desk, Choices::default());
        // An open spot is his before anybody is asked to sit.
        if desk.board(p.day).is_none() || p.open(&desk) {
            continue;
        }
        let (Some(tray), Some((started, sat))) = (p.tray(false), p.made(&desk)) else { continue };
        assert_eq!((started, sat.len()), (tray.choice, usize::from(tray.over.is_some())), "{tray:?}");
        // Which starter sits can differ where several have no game.
        let roster = week_roster(&desk.source);
        assert!(sat.iter().all(|id| roster.iter().any(|x| x.id == *id && x.games[p.day].is_none())));
        *(if started { &mut starts } else { &mut stays }) += 1;
    }
    assert!(starts > 50 && stays > 10, "{starts} started, {stays} left on the bench");
}

/// The desk can still be open on the day a pickup was scheduled for.
#[test]
fn on_the_day_itself_nobody_whose_game_has_started_moves_for_him() {
    let slots = |case: &Case, facts: &Facts, today: usize, add: Option<AddPick>| -> BTreeMap<i64, i64> {
        let desk = DeskFacts { free_agents: case.pool.clone(), ..case.desk.clone() };
        let act = add.map(|pick| Act::Add { pick: Some(pick) });
        let seen = view(&DeskRequest { week: facts.clone(), desk, act, ..Default::default() }, None);
        let lineups = seen.expect("an answer").grid.lineups;
        let seats = lineups.slots.iter().zip(&lineups.seats[today]);
        seats.filter_map(|(row, seat)| Some((seat.as_ref()?.player_id, row.slot_id))).collect()
    };
    let mut held = 0;
    for case in &cases() {
        let Some(today) = Desk::new(&case.facts, &case.desk, Choices::default()).source.today_index else { continue };
        let before = slots(case, &case.facts, today, None);
        for (fa, &drop) in case.pool.iter().flat_map(|fa| before.keys().step_by(4).map(move |id| (fa, id))) {
            let pick = AddPick { player: fa.player_id, drop: Some(drop), from: Some(today), ..AddPick::default() };
            let after = slots(case, &case.facts, today, Some(pick));
            let moved = |now: &BTreeMap<i64, i64>, id: &i64| *id != drop && now.get(id) != before.get(id);
            let Some(&id) = before.keys().find(|id| moved(&after, id)) else { continue };
            // The same day once his game has started.
            let mut facts = case.facts.clone();
            let Some(board) = facts.boards.as_mut().and_then(|b| b.get_mut(today)?.as_mut()) else { continue };
            board.players.iter_mut().filter(|p| p.player_id == id).for_each(|p| p.locked = true);
            let now = slots(case, &facts, today, Some(pick));
            assert!(!moved(&now, &id), "{id} is in a game");
            held += 1;
        }
    }
    assert!(held > 20, "{held}");
}

#[test]
fn the_terminals_plan_says_the_same_and_the_pickup_carries_the_choice() {
    let cases = cases();
    let mut told = 0;
    for p in pickups(&cases).step_by(5) {
        for bench in [false, true] {
            let (Some((plan, write)), Some(tray)) = (p.plan(bench), p.tray(bench)) else { continue };
            let Write::Schedule { start_over_idle, day, .. } = write else { panic!("a pickup: {write:?}") };
            assert_eq!((start_over_idle, day), (tray.choice && !bench, p.day));
            assert_eq!(plan.over.and_then(|o| o.who.espn_id), tray.over.as_ref().map(|o| o.id));
            assert_eq!((plan.choice, plan.benched), (tray.choice, tray.benched));
            told += usize::from(tray.over.is_some());
        }
    }
    assert!(told > 0);
}

#[test]
fn an_add_made_now_has_nothing_to_choose() {
    let cases = cases();
    for case in &cases {
        let desk = Desk::new(&case.facts, &case.desk, Choices::default());
        let (Some(fa), Some(out)) = (case.pool.first(), desk.source.mine.first()) else { continue };
        let pick = AddPick { player: fa.player_id, drop: Some(out.id), bench: true, ..AddPick::default() };
        let desk = DeskFacts { free_agents: case.pool.clone(), ..case.desk.clone() };
        let act = Some(Act::Add { pick: Some(pick) });
        let seen =
            view(&DeskRequest { week: case.facts.clone(), desk, act, ..Default::default() }, None).expect("an answer");
        assert!(!seen.choices.add.expect("kept").bench, "the box is a scheduled pickup's");
        let add = seen.tray.iter().find_map(|t| t.add.as_ref()).expect("in the tray");
        assert!(!add.choice && add.over.is_none() && !add.benched);
    }
}
