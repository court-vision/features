//! The writes the terminal plans on its own: `ir`, `auto` and `cancel`, on the weeks of the parity
//! fixture (`fixtures/plan_parity.json.gz`). `swap`, `start`, `bench`, `drop` and `add` are held to the
//! web pane's plans in `plan_parity.rs`.

mod answers;

use std::collections::BTreeMap;

use fantasy::desk::choices::Choices;
use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::{Desk, DeskFacts};
use fantasy::roster_rules::{Named, Pending};
use fantasy::terminal::plans::{answer, Plan, PlanAnswer, PlanAsk, PlanOp, PlanRequest, Write};
use fantasy::week::board::{LineupPlayer, LineupState};
use fantasy::week::facts::Facts;
use fantasy::week::source::DayKind;
use serde::Deserialize;
use sport::Sport;

const BE: i64 = 12;
const IR: i64 = 13;

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    pool: Vec<FreeAgent>,
}

fn weeks() -> Vec<PlanRequest> {
    let ask =
        PlanAsk { team: "Paint Beasts".into(), day: None, op: PlanOp::Auto { week: true }, tz: None, today: None };
    answers::cases::<Case>("PLAN_PARITY", "plan_parity.json.gz")
        .into_iter()
        .map(|c| PlanRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: ask.clone() })
        .collect()
}

fn asked(req: &PlanRequest, day: Option<usize>, op: PlanOp) -> PlanRequest {
    // Today's fill is the backend's: the lineup as it stands.
    let ask = PlanAsk { day, op, today: Some(vec![]), ..req.ask.clone() };
    PlanRequest { ask, ..req.clone() }
}

fn made(req: &PlanRequest) -> Result<(Plan, Write), String> {
    match answer(req).expect("an answer") {
        PlanAnswer { plan: Some(plan), write: Some(write), error: None } => Ok((*plan, write)),
        PlanAnswer { plan: None, write: None, error: Some(error) } => Err(error),
        _ => panic!("a plan with its write, or why there is none"),
    }
}

/// The boards of the days still to play.
fn boards(req: &PlanRequest) -> impl Iterator<Item = (usize, &LineupState)> {
    let days = Desk::new(&req.week, &req.desk, Choices::default()).source.days;
    let boards = req.week.boards.as_deref().unwrap_or_default();
    boards
        .iter()
        .zip(days)
        .enumerate()
        .filter_map(|(i, (b, d))| Some((i, b.as_ref().filter(|_| d.kind != DayKind::Past)?)))
}

fn sits(board: &LineupState) -> BTreeMap<i64, i64> {
    board.players.iter().map(|p| (p.player_id, p.lineup_slot_id)).collect()
}

/// The week once these lineups are sent.
fn sent(req: &PlanRequest, lineups: &BTreeMap<usize, BTreeMap<i64, i64>>) -> PlanRequest {
    let mut req = req.clone();
    for (day, lineup) in lineups {
        let board = req.week.boards.as_mut().and_then(|b| b[*day].as_mut()).expect("a board that was written");
        for p in &mut board.players {
            p.lineup_slot_id = lineup[&p.player_id];
        }
    }
    req
}

#[test]
fn auto_fills_a_later_day_once() {
    let (mut filled, mut set) = (0, 0);
    for req in weeks() {
        for (day, board) in boards(&req).filter(|(d, _)| Some(*d) != req.week.today_day) {
            let ask = asked(&req, Some(day), PlanOp::Auto { week: false });
            let (plan, write) = match made(&ask) {
                Ok(made) => made,
                Err(why) => {
                    set += usize::from(why.ends_with("best lineup is in already"));
                    continue;
                }
            };
            let Write::Lineup { day: on, moves, roster_version, .. } = write else { panic!("one day: {write:?}") };
            assert_eq!((on, Some(roster_version)), (day, board.roster_version.clone()));
            assert_eq!(plan.moves.len(), moves.len());
            // ESPN carries the day into those after it, which can cost more than it wins: it says so.
            assert_eq!(plan.gain.expect("a gain") < -0.05, plan.timing.is_some(), "{plan:?}");
            assert!(plan.days.is_empty());
            let mut lineup = sits(board);
            for m in &moves {
                assert_eq!(lineup.insert(m.player_id, m.to_slot_id), Some(m.from_slot_id));
            }
            let after = sent(&ask, &BTreeMap::from([(day, lineup)]));
            assert!(made(&after).unwrap_err().ends_with("best lineup is in already"), "once is enough");
            filled += 1;
        }
    }
    assert!(filled > 10 && set > 0, "{filled} filled, {set} set already");
}

#[test]
fn auto_for_the_week_plans_each_day_on_what_the_days_before_it_leave() {
    let (mut several, mut carried) = (0, 0);
    for req in weeks() {
        let week = asked(&req, None, PlanOp::Auto { week: true });
        let Ok((plan, write)) = made(&week) else { continue };
        let Write::Lineups { days } = write else { panic!("the week's: {write:?}") };
        assert_eq!(plan.days.len(), days.len());
        assert!(plan.day.is_none() && plan.moves.is_empty());
        several += usize::from(days.len() > 1);
        let mut lineups = BTreeMap::new();
        for d in &days {
            let lineup: BTreeMap<i64, i64> = d.lineup.iter().copied().collect();
            let raw = boards(&req).find(|(on, _)| *on == d.day).expect("its board").1;
            assert!(!d.moves.is_empty(), "a day with nothing to send isn't written");
            assert_eq!(Some(d.scoring_period_id), raw.scoring_period_id);
            let found = sits(raw);
            for m in &d.moves {
                assert_eq!(lineup[&m.player_id], m.to_slot_id);
                carried += usize::from(found[&m.player_id] != m.from_slot_id);
            }
            lineups.insert(d.day, lineup);
        }
        // Sent, there is nothing left to do on the days it wrote.
        let after = sent(&week, &lineups);
        for day in lineups.keys().filter(|d| Some(**d) != req.week.today_day) {
            let again = made(&asked(&after, Some(*day), PlanOp::Auto { week: false }));
            assert!(again.unwrap_err().ends_with("best lineup is in already"));
        }
    }
    assert!(several > 5, "{several} weeks with more than one day to write");
    assert!(carried > 0, "a move that starts where an earlier day's lineup put him");
}

#[test]
fn auto_on_today_is_the_lineup_editors_fill() {
    let req = weeks().into_iter().find(|r| {
        let today = r.week.today_day;
        boards(r).any(|(d, b)| Some(d) == today && b.can_write && benched(b).is_some())
    });
    let req = req.expect("a week with someone to bench today");
    let today = req.week.today_day;
    let board = boards(&req).find(|(d, _)| Some(*d) == today).expect("today's board").1;
    let (p, _) = benched(board).expect("someone to bench");
    let mut ask = asked(&req, None, PlanOp::Auto { week: false });
    ask.ask.today = Some(vec![(p, BE)]);
    match made(&ask) {
        Ok((_, Write::Lineup { day, moves, .. })) => {
            assert_eq!(Some(day), today);
            assert!(!moves.is_empty());
        }
        other => panic!("{other:?}"),
    }
    ask.ask.today = None;
    assert_eq!(made(&ask).unwrap_err(), "today's best lineup couldn't be worked out: try again");
}

/// A starter who can go to the bench, and his spot.
fn benched(board: &LineupState) -> Option<(i64, i64)> {
    let can = |p: &&LineupPlayer| Sport::Nba.slots().is_active(p.lineup_slot_id) && !p.locked && p.has_game_today;
    board.players.iter().find(can).map(|p| (p.player_id, p.lineup_slot_id))
}

#[test]
fn ir_takes_an_injured_player_while_a_spot_is_open() {
    let injured =
        |p: &LineupPlayer| p.injury_status.as_deref() == Some("OUT") && p.eligible_slot_ids.contains(&IR) && !p.locked;
    let (mut moved, mut waits, mut full, mut healthy, mut back) = (0, 0, 0, 0, 0);
    for req in weeks() {
        let desk = Desk::new(&req.week, &req.desk, Choices::default());
        for (day, board) in boards(&req).filter(|(_, b)| b.can_write) {
            let spots = board.slots.iter().find(|s| s.slot_id == IR).map_or(0, |s| s.count);
            let held = board.players.iter().filter(|p| p.lineup_slot_id == IR).count() as i64;
            for p in &board.players {
                let got = made(&asked(&req, Some(day), PlanOp::Ir { p: p.player_id }));
                // Made for today, or for tomorrow once today's games have started (`tests/desk.rs`).
                let later = desk.source.days[day].kind == DayKind::Future && desk.adds_from != Some(day);
                let early = later && !req.desk.sample;
                if p.lineup_slot_id == IR {
                    assert!(got.unwrap_err().contains("is on IR already: start "));
                    back += 1;
                } else if injured(p) && held < spots && early {
                    assert!(got.as_ref().is_err_and(|why| why.starts_with("ESPN takes ")), "{got:?}");
                    waits += 1;
                } else if injured(p) && held < spots {
                    let Ok((plan, Write::Lineup { moves, .. })) = got else { panic!("{got:?}") };
                    let m = moves.iter().map(|m| (m.player_id, m.to_slot_id)).collect::<Vec<_>>();
                    assert_eq!((m, plan.moves[0].to.as_str()), (vec![(p.player_id, IR)], "IR"));
                    moved += 1;
                } else if injured(p) && spots > 0 {
                    let why = got.unwrap_err();
                    assert!(why.starts_with("IR is full ("), "{why}");
                    // A swap is named only where ESPN would take it.
                    let holders = board.players.iter().filter(|h| h.lineup_slot_id == IR);
                    let swap = |h: &LineupPlayer| PlanOp::Swap { a: p.player_id, b: h.player_id };
                    let takes =
                        |r: &Result<_, String>| r.as_ref().err().is_none_or(|why| why.starts_with("ESPN takes "));
                    let can = holders.into_iter().any(|h| takes(&made(&asked(&req, Some(day), swap(h)))));
                    assert_eq!(why.ends_with(" trades their spots"), can, "{why}");
                    full += 1;
                } else if !p.injured && p.injury_status.as_deref().is_none_or(|s| s == "ACTIVE") {
                    assert!(got.is_err());
                    healthy += 1;
                }
            }
        }
    }
    let all = [moved, waits, full, healthy, back];
    assert!(all.iter().all(|&n| n > 0), "{all:?}");
}

/// The week with its first free agent on waivers until a date, in a league that bids for them or doesn't.
fn on_waivers(req: &PlanRequest, until: &str, bids: Option<bool>) -> Option<PlanRequest> {
    let mut req = req.clone();
    let until = until.parse().expect("a date");
    let fa = req.pool.first_mut()?;
    (fa.acquisition_status, fa.waivers_until) = (Some("waivers".into()), Some(until));
    req.desk.adds.as_mut()?.bids = bids;
    Some(req)
}

#[test]
fn a_claim_is_for_the_day_his_waivers_end() {
    let (mut claimed, mut next_day) = (0, 0);
    for week in weeks() {
        let desk = Desk::new(&week.week, &week.desk, Choices::default());
        let days = desk.source.days.clone();
        let (Some(today), Some(out)) = (desk.source.today_index, desk.source.mine.first()) else { continue };
        let adds_from = desk.adds_from;
        for until in days.iter().filter(|d| d.kind == DayKind::Future).map(|d| d.index) {
            let Some(req) = on_waivers(&week, &days[until].date, Some(false)) else { continue };
            let fa = req.pool[0].clone();
            let add = |claim| PlanOp::Add { fa: fa.player_id, drop: Some(out.id), bench: false, claim };
            let Ok((plan, write)) = made(&asked(&req, None, add(Some(true)))) else { continue };
            // Whatever day the prompt is in, and also when an add made now would land on that day.
            let Write::Schedule { day, claim_on_waivers, .. } = write else { panic!("a pickup: {write:?}") };
            assert_eq!((day, claim_on_waivers), (until, true));
            let claim = plan.claim.expect("the claim");
            assert!(claim.on && claim.until.starts_with(&days[until].dow), "{claim:?}");
            assert_eq!(plan.day.as_ref(), Some(&claim.until));
            let timing = plan.timing.expect("when");
            assert!(timing.starts_with("Claimed ") && timing.ends_with(&days[until].dow), "{timing}");
            claimed += 1;
            next_day += usize::from(adds_from == Some(until));

            // Made now he is refused, and told of the claim only where the client can ask for one.
            let hint = format!("{} is on waivers until {}: add --claim claims him", fa.name, claim.until);
            assert_eq!(made(&asked(&req, None, add(Some(false)))).unwrap_err(), hint);
            assert_eq!(made(&asked(&req, None, add(None))).unwrap_err(), format!("{} is on waivers.", fa.name));
            // Scheduled for a later day without the claim, the plan says that he could be claimed.
            if let Ok((plan, write)) = made(&asked(&req, Some(until), add(Some(false)))) {
                assert!(matches!(write, Write::Schedule { claim_on_waivers: false, .. }), "{write:?}");
                assert_eq!(plan.claim.map(|c| (c.until, c.on)), Some((claim.until.clone(), false)));
                assert!(plan.timing.is_some_and(|t| t.starts_with("Made ")));
            }
            // A league that bids, one that wasn't read, a day already begun, and a player free to add.
            let refused = |req: &PlanRequest| made(&asked(req, None, add(Some(true)))).unwrap_err();
            let bids = refused(&on_waivers(&week, &days[until].date, Some(true)).unwrap());
            assert_eq!(bids, "this league bids for players on waivers, which Court Vision can't do yet");
            assert!(refused(&on_waivers(&week, &days[until].date, None).unwrap()).contains("couldn't be read"));
            let begun = refused(&on_waivers(&week, &days[today].date, Some(false)).unwrap());
            assert!(begun.ends_with("which isn't a day left in this week"), "{begun}");
            let mut free = req.clone();
            free.pool[0].acquisition_status = Some("free_agent".into());
            assert_eq!(refused(&free), format!("{} isn't on waivers: add him without --claim", fa.name));
        }
    }
    assert!(claimed > 5 && next_day > 0, "{claimed} claimed, {next_day} for the day after today's first tip");
}

#[test]
fn cancel_calls_off_a_pickup_that_waits() {
    let mut req = weeks().remove(0);
    let mine = boards(&req).next().expect("a board").1.players[0].clone();
    let pending = |id: i64, name: &str, lane: bool| Pending {
        add: Named { id: 4395651, name: name.into() },
        drop: Some(mine.player_id),
        date: "2026-12-24".parse().expect("a date"),
        id: Some(id),
        lane,
    };
    req.desk.pickups = vec![pending(7, "Coby White", false), pending(8, "Luke Kornet", true)];
    let cancel = |pickup| made(&asked(&req, None, PlanOp::Cancel { pickup }));
    let (plan, write) = cancel(7).expect("a plan");
    assert_eq!(write, Write::Cancel { pickup: 7 });
    assert_eq!((plan.kind.as_str(), plan.day.as_deref()), ("cancel", Some("Thu 12/24")));
    assert_eq!(plan.add.expect("who was coming").who.name, "Coby White");
    assert_eq!(plan.drop.expect("who stays").who.name, mine.name);
    assert_eq!(cancel(8).unwrap_err(), "a stream lane made the pickup of Luke Kornet: stop the lane on the Week desk");
    assert_eq!(cancel(9).unwrap_err(), "that pickup isn't waiting any more: pickups lists the ones that are");
}

/// The week once a move made after `day`'s first tip drops `p`: ESPN keeps him on that day's board,
/// flagged as dropped, and leaves him off every board after it.
fn dropping(req: &PlanRequest, day: usize, p: i64) -> PlanRequest {
    let mut req = req.clone();
    for board in req.week.boards.iter_mut().flatten().skip(day + 1).flatten() {
        board.players.retain(|x| x.player_id != p);
    }
    req
}

/// Today, when tomorrow's board was read: the one day a move made can leave a player on the roster.
fn with_next(req: &PlanRequest) -> impl Iterator<Item = (usize, &LineupState)> {
    let read = |d: usize| req.week.boards.as_deref().and_then(|b| b.get(d + 1)).is_some_and(Option::is_some);
    boards(req).filter(move |(d, b)| Some(*d) == req.week.today_day && b.can_write && read(*d))
}

fn moved_on(write: &Write, day: usize) -> Vec<i64> {
    match write {
        Write::Lineup { day: on, moves, .. } if *on == day => moves.iter().map(|m| m.player_id).collect(),
        Write::Lineups { days } => {
            days.iter().filter(|d| d.day == day).flat_map(|d| d.moves.iter().map(|m| m.player_id)).collect()
        }
        _ => Vec::new(),
    }
}

#[test]
fn a_player_a_move_made_drops_is_refused_by_name() {
    let mut refused = 0;
    for req in weeks() {
        for (day, board) in with_next(&req) {
            let Some((p, _)) = benched(board) else { continue };
            let name = &board.players.iter().find(|x| x.player_id == p).expect("on the board").name;
            let ops = [
                PlanOp::Bench { p },
                PlanOp::Ir { p },
                PlanOp::Set { moves: vec![[p, BE]] },
                PlanOp::Swap { a: p, b: board.players.iter().find(|x| x.player_id != p).expect("two").player_id },
            ];
            // Until then the bench takes him.
            assert!(made(&asked(&req, Some(day), PlanOp::Bench { p })).is_ok());
            let gone = dropping(&req, day, p);
            for op in ops {
                let why = made(&asked(&gone, Some(day), op.clone())).unwrap_err();
                let head = format!("{name} is dropped already: a move made earlier takes him off your roster from ");
                assert!(why.starts_with(&head) && why.contains(", so ESPN won't move him on "), "{op:?}: {why}");
            }
            // The day after, he isn't on the roster at all.
            let after = made(&asked(&gone, Some(day + 1), PlanOp::Bench { p }));
            assert!(after.unwrap_err().ends_with("isn't on that day's roster"));
            refused += 1;
        }
    }
    assert!(refused > 10, "{refused} refused");
}

#[test]
fn nothing_planned_moves_a_player_a_move_made_drops() {
    let (mut bumped, mut filled) = (0, 0);
    for req in weeks() {
        for (day, board) in with_next(&req) {
            // A start that bumps a starter with no game to the bench leaves him where he is instead.
            for q in board.players.iter().filter(|q| q.lineup_slot_id == BE) {
                let Ok((_, write)) = made(&asked(&req, Some(day), PlanOp::Start { p: q.player_id })) else { continue };
                let Some(&p) = moved_on(&write, day).iter().find(|&&m| m != q.player_id) else { continue };
                let held = made(&asked(&dropping(&req, day, p), Some(day), PlanOp::Start { p: q.player_id }));
                if let Ok((_, write)) = &held {
                    assert!(!moved_on(write, day).contains(&p), "bumped on his last day: {write:?}");
                }
                bumped += 1;
            }
            // Today's best lineup is the backend's; a seat it gives him isn't taken.
            let seats = board.players.iter().flat_map(|q| {
                let to = q.eligible_slot_ids.iter().filter(move |&&s| s != q.lineup_slot_id);
                to.map(move |&s| (q.player_id, s))
            });
            for (p, slot) in seats {
                let mut ask = asked(&req, None, PlanOp::Auto { week: false });
                ask.ask.today = Some(vec![(p, slot)]);
                let Ok((_, write)) = made(&ask) else { continue };
                if !moved_on(&write, day).contains(&p) {
                    continue;
                }
                if let Ok((_, write)) = made(&dropping(&ask, day, p)) {
                    assert!(!moved_on(&write, day).contains(&p), "filled on his last day: {write:?}");
                }
                filled += 1;
            }
        }
    }
    assert!(bumped > 0 && filled > 5, "{bumped} bumped, {filled} filled");
}
