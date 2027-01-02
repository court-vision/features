//! The Week desk's own math on small made-up weeks: the cases of the frontend's `week-autoslot`,
//! `market`, `lanes`, `matchup-day`, `matchup-week` and `matchup-race` tests, which this replaces.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use fantasy::desk::{autoslot, duel, lanes, market, race};
use fantasy::week::board::{LineupPlayer, LineupSlotDef, LineupState, Staged};
use fantasy::week::grid::{CellState, DailyLineups, DayTotal, GridCell, Leave, Seat, SeatGroup, SlotRowDef, WeekGrid};
use fantasy::week::source::{
    DayGame, DayKind, GameStatus, Gone, MatchupCategory, PerSide, Ruling, Side, SourceOpponent, SourcePlayer, StatLine,
    WeekCategory, WeekDay, WeekSource,
};
use sport::Sport;

const PG: i64 = 0;
const G: i64 = 5;
const UT: i64 = 11;
const BE: i64 = 12;
const IR: i64 = 13;

const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Monday 9 November on. `today`: its index; none for a week that is over.
fn week(today: Option<usize>) -> Vec<WeekDay> {
    let kind = |i| match today {
        Some(t) if i == t => DayKind::Today,
        Some(t) if i > t => DayKind::Future,
        _ => DayKind::Past,
    };
    let day = |(index, dow): (usize, &&str)| WeekDay {
        index,
        date: format!("2026-11-{:02}", 9 + index),
        dow: dow.to_string(),
        kind: kind(index),
    };
    NAMES.iter().enumerate().map(day).collect()
}

fn game(status: GameStatus, fpts: Option<f64>) -> DayGame {
    DayGame {
        opp: Some("vs LAL".into()),
        time: Some("19:30".into()),
        date: None,
        status,
        fpts,
        clock: None,
        on_court: false,
        remaining: if status == GameStatus::Final { 0.0 } else { 1.0 },
        out: false,
        line: None,
        expected: None,
        expected_by: None,
        ruling: None,
        holds: None,
        night: None,
        chance: None,
        if_plays: None,
        starts: None,
        rests: false,
    }
}

fn mine(id: i64, avg: f64) -> SourcePlayer {
    SourcePlayer {
        id,
        name: format!("P{id}"),
        team: "SAS".into(),
        nba_id: None,
        avg,
        day_avg: None,
        season: None,
        injury: None,
        eligible: vec![G, UT],
        games: vec![None; 7],
    }
}

fn theirs(id: i64, slot: &str, avg: f64) -> SourceOpponent {
    SourceOpponent {
        id,
        name: format!("O{id}"),
        avg,
        active: slot != "BE",
        games: vec![None; 7],
        team: "LAL".into(),
        nba_id: None,
        slot: slot.into(),
        injury: None,
    }
}

fn source(today: Option<usize>, players: Vec<SourcePlayer>, opponents: Vec<SourceOpponent>) -> WeekSource {
    let nothing = || vec![None; 7];
    WeekSource {
        sport: Sport::Nba,
        period: 4,
        days: week(today),
        today_index: today,
        you: Side { name: "You".into(), current: None },
        opp: Side { name: "Them".into(), current: None },
        mine: players,
        opponents,
        past_totals: PerSide { you: nothing(), opp: nothing() },
        past_lineups: PerSide { you: vec![None; 7], opp: vec![None; 7] },
        gone: Gone { mine: vec![], opp: vec![] },
        arriving: vec![],
        on_roster: None,
        active_slot_count: 2,
        format: "points".into(),
        categories: vec![],
        week_categories: None,
        so_far: None,
        limit: None,
        minimum: None,
    }
}

fn total(actual: Option<f64>, projected: f64) -> DayTotal {
    DayTotal { actual, projected: Some(projected), starts: 0, line: None, led: None, parts: None }
}

/// A grid of one G, one UT, one bench spot and a drop row; `seats[day]` says who sits in each.
fn grid(days: Vec<WeekDay>, seats: Vec<[Option<Seat>; 4]>) -> WeekGrid {
    let slot = |(key, slot_id, slot, group): (&str, i64, &str, SeatGroup)| SlotRowDef {
        key: key.into(),
        slot_id,
        slot: slot.into(),
        group,
    };
    let slots = [
        ("g", G, "G", SeatGroup::Active),
        ("ut", UT, "UT", SeatGroup::Active),
        ("be", BE, "BE", SeatGroup::Bench),
        ("drop", -1, "DROP", SeatGroup::Drop),
    ];
    let n = days.len();
    WeekGrid {
        days,
        view_day: 0,
        rows: vec![],
        lineups: DailyLineups {
            slots: slots.map(slot).to_vec(),
            seats: seats.into_iter().map(Vec::from).collect(),
            board_day: None,
            editable: vec![true; n],
            as_it_stood: vec![true; n],
        },
        you: vec![total(None, 0.0); n],
        opp: vec![total(None, 0.0); n],
        now: PerSide { you: 0.0, opp: 0.0 },
        projected: PerSide { you: 0.0, opp: 0.0 },
        starts_left: PerSide { you: 0, opp: 0 },
        limit: None,
        minimum: None,
        their_late: HashSet::new(),
    }
}

/// A seat whose game counts.
fn starts(player_id: i64) -> Option<Seat> {
    let cell = GridCell { state: CellState::Upcoming, counts: true, ..GridCell::none() };
    Some(Seat { player_id, cell, staged: false, incoming: false, shifted: None, outgoing: None, dropped: None })
}

fn sits(player_id: i64) -> Option<Seat> {
    starts(player_id).map(|s| Seat { cell: GridCell { counts: false, ..s.cell }, ..s })
}

mod the_lineups_sent {
    use super::*;
    use autoslot::{held_moves, lineups_before_send, plan_days, unstage_held, whole_lineup, Carry};
    use fantasy::week::board::normalize;

    const X: i64 = 1;
    const Y: i64 = 2;
    const Z: i64 = 3;
    const W: i64 = 4;
    const HURT: i64 = 5;
    /// As ESPN holds every day: Y starts at G, Z at UT; X and W sit; Hurt is on IR.
    const NOW: [(i64, i64); 5] = [(X, BE), (Y, G), (Z, UT), (W, BE), (HURT, IR)];

    fn board(slots: [(i64, i64); 5]) -> LineupState {
        let player = |(id, slot): (i64, i64)| LineupPlayer {
            player_id: id,
            name: format!("P{id}"),
            lineup_slot_id: slot,
            eligible_slot_ids: if id == HURT { vec![G, UT, BE, IR] } else { vec![G, UT, BE] },
            injury_status: (id == HURT).then(|| "OUT".into()),
            ..Default::default()
        };
        super::board(&[(G, 1), (UT, 1), (BE, 3), (IR, 1)], slots.map(player).to_vec())
    }

    fn flat() -> Vec<Option<LineupState>> {
        vec![Some(board(NOW)); 4]
    }

    fn carry<'a>(
        boards: &'a [Option<LineupState>],
        staged: &'a BTreeMap<usize, Staged>,
        held: &'a BTreeSet<usize>,
    ) -> Carry<'a> {
        Carry { boards, staged, held, today: Some(0), first_open: 0, leaves: &[] }
    }

    /// X starts over Y on the first day.
    fn x_for_y() -> Staged {
        Staged::from([(X, G), (Y, BE)])
    }

    #[test]
    fn a_day_without_an_edit_takes_the_one_before_it_until_a_day_has_its_own() {
        let (mut boards, staged, held) = (flat(), BTreeMap::from([(0, x_for_y())]), BTreeSet::new());
        let slot = |boards: &[Option<LineupState>], day: usize, id| {
            lineups_before_send(&carry(boards, &staged, &held))[day].as_ref().unwrap()[&id]
        };
        assert_eq!(
            [slot(&boards, 0, X), slot(&boards, 1, X), slot(&boards, 1, Y), slot(&boards, 3, X)],
            [BE, G, BE, G]
        );
        boards[2] = Some(board([(X, BE), (Y, G), (Z, BE), (W, UT), (HURT, IR)]));
        assert_eq!([slot(&boards, 2, W), slot(&boards, 2, X)], [UT, BE]);
    }

    #[test]
    fn a_player_leaving_is_not_an_edit_of_the_day_he_is_gone_from() {
        let mut boards = flat();
        for b in boards.iter_mut().skip(1).flatten() {
            b.players.retain(|p| p.player_id != W);
        }
        let (staged, held) = (BTreeMap::from([(0, x_for_y())]), BTreeSet::new());
        let leaves = [Leave { id: W, from: 1 }];
        let before = lineups_before_send(&Carry { leaves: &leaves, ..carry(&boards, &staged, &held) });
        assert_eq!(before[1].as_ref().unwrap()[&X], G);
    }

    #[test]
    fn a_held_day_moves_back_what_the_day_before_carries_in() {
        let boards = flat();
        let b = boards[1].as_ref().unwrap();
        let plan = whole_lineup(b, &Staged::new());
        let (staged, held) = (BTreeMap::from([(0, x_for_y()), (1, plan.clone())]), BTreeSet::from([1]));
        let before = lineups_before_send(&carry(&boards, &staged, &held));
        // It ends as planned, so the next day takes its plan.
        assert_eq!(before[2].as_ref().unwrap()[&X], BE);
        let plan = normalize(b, &plan);
        let back: BTreeSet<_> = held_moves(b, before[1].as_ref(), &plan)
            .iter()
            .map(|m| (m.player_id, m.from_slot_id, m.to_slot_id))
            .collect();
        assert_eq!(back, BTreeSet::from([(X, G, BE), (Y, BE, G)]));
        // Taking X back leaves him, and the one he swaps with, as carried in.
        let next = unstage_held(b, before[1].as_ref(), &plan, X);
        assert_eq!([next[&X], next[&Y]], [G, BE]);
        assert!(held_moves(b, before[1].as_ref(), &normalize(b, &next)).is_empty());
    }

    /// The first two of the day's players take G and UT, everyone else sits.
    fn planner(day: usize, b: &LineupState) -> Option<Staged> {
        let playing: [&[i64]; 4] = [&[X, Y, Z], &[Y, Z, W], &[X, W], &[Y, Z, W]];
        let healthy = b.players.iter().filter(|p| p.lineup_slot_id != IR);
        let mut plan: Staged = healthy.map(|p| (p.player_id, BE)).collect();
        plan.extend([(playing[day][0], G), (playing[day][1], UT)]);
        Some(normalize(b, &plan))
    }

    #[test]
    fn each_day_is_planned_on_the_lineup_carried_in_and_held_whole() {
        let (boards, staged, held) = (flat(), BTreeMap::new(), BTreeSet::new());
        let out = plan_days(&carry(&boards, &staged, &held), &[0, 1, 2, 3], planner);
        assert_eq!(out.held, BTreeSet::from([0, 1, 2, 3]));
        assert_eq!(out.changed, [0, 1, 2, 3]);
        // The first day starts X, his only game; the next sits him again, though the edit carries him in.
        assert_eq!(out.staged[&0], Staged::from([(X, G), (Y, UT), (Z, BE), (W, BE), (HURT, IR)]));
        assert_eq!(out.staged[&1], Staged::from([(X, BE), (Y, G), (Z, UT), (W, BE), (HURT, IR)]));
        // The last day's plan is ESPN's own lineup, but the day before would carry over it.
        let before = lineups_before_send(&carry(&boards, &out.staged, &out.held));
        let last = boards[3].as_ref().unwrap();
        assert!(!held_moves(last, before[3].as_ref(), &normalize(last, &out.staged[&3])).is_empty());
    }

    #[test]
    fn a_day_already_as_planned_or_without_a_plan_is_left_alone() {
        let (boards, held) = (flat(), BTreeSet::new());
        let none = BTreeMap::new();
        let same = plan_days(&carry(&boards, &none, &held), &[1], |_, _| Some(Staged::new()));
        assert!(same.held.is_empty() && same.staged.is_empty() && same.changed.is_empty());

        let mine = Staged::from([(X, UT), (Z, BE)]);
        let staged = BTreeMap::from([(0, mine.clone())]);
        let plan = |day, b: &LineupState| if day == 0 { None } else { planner(day, b) };
        let out = plan_days(&carry(&boards, &staged, &held), &[0, 1], plan);
        assert_eq!((&out.staged[&0], out.held), (&mine, BTreeSet::from([1])));
    }
}

/// A move on a later day, which shows the lineup today's staged moves carry into it (James, 2026-12-22):
/// it starts from that lineup, and the day sends only what is its own.
mod a_later_day {
    use super::*;
    use fantasy::desk::choices::{apply, Act, AddPick, Choices};
    use fantasy::desk::market::FreeAgent;
    use fantasy::desk::state::{Desk, DeskFacts};
    use fantasy::desk::view::{view, DeskRequest, DeskView, Look};
    use fantasy::week::facts::{DailyMatchup, Facts, Matchup, MatchupPlayer, MatchupTeam, WeeklyMatchup};
    use Act::{Clear, Move, Unmove};

    const X: i64 = 1;
    const Y: i64 = 2;
    const Z: i64 = 3;
    const W: i64 = 4;
    const TODAY: usize = 0;
    const LATER: usize = 2;

    /// Every day on ESPN: Y starts at G and Z at UT, X and W sit.
    fn facts() -> Facts {
        facts_on(TODAY)
    }

    /// The same week seen on another of its days. The days before it have no lineup on record.
    fn facts_on(today: usize) -> Facts {
        let kind = |d: DayKind| match d {
            DayKind::Past => "past",
            DayKind::Today => "today",
            DayKind::Future => "future",
        };
        let days = week(Some(today)).into_iter().map(|d| DailyMatchup {
            date: d.date,
            day_type: kind(d.kind).into(),
            day_of_week: d.dow,
            day_index: d.index as i64,
            ..Default::default()
        });
        let seats = [(X, BE), (Y, G), (Z, UT), (W, BE)];
        let board = |day: usize| {
            let players = seats.iter().map(|&(id, slot)| seated(id, slot, &[G, UT], 20.0)).collect();
            let nba_date = Some(format!("2026-11-{:02}", 9 + day));
            LineupState { nba_date, ..super::board(&[(G, 1), (UT, 1), (BE, 3)], players) }
        };
        let roster = seats.iter().map(|&(id, _)| MatchupPlayer { player_id: id, ..Default::default() }).collect();
        Facts {
            week: WeeklyMatchup { days: days.collect(), ..Default::default() },
            live: Some(Matchup { your_team: MatchupTeam { roster, ..Default::default() }, ..Default::default() }),
            boards: Some((0..7).map(|day| (day >= today).then(|| board(day))).collect()),
            today_day: Some(today),
            ..Default::default()
        }
    }

    /// The choices after these presses, one after another.
    fn press(acts: &[Act]) -> Choices {
        let (week, desk) = (facts(), DeskFacts::default());
        acts.iter().fold(Choices::default(), |choices, act| apply(&Desk::new(&week, &desk, choices), act).choices)
    }

    fn seen(choices: Choices) -> DeskView {
        let (week, desk) = (facts(), DeskFacts::default());
        view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).expect("a desk")
    }

    /// Who starts on a day, at G and UT.
    fn starters(view: &DeskView, day: usize) -> [Option<i64>; 2] {
        let slots = &view.grid.lineups.slots;
        let at =
            |slot| slots.iter().position(|s| s.slot_id == slot).and_then(|i| view.grid.lineups.seats[day][i].as_ref());
        [G, UT].map(|slot| at(slot).map(|s| s.player_id))
    }

    /// A move in the tray: who, from where, to where.
    type Sent = (i64, i64, i64);

    fn tray(view: &DeskView) -> Vec<(usize, Vec<Sent>)> {
        let moves = |t: &fantasy::desk::view::TrayDay| {
            let mut out: Vec<_> = t.moves.iter().map(|m| (m.player.id, m.from, m.to)).collect();
            out.sort();
            (t.day.unwrap(), out)
        };
        view.tray.iter().map(moves).collect()
    }

    fn x_for_y() -> Act {
        Move { day: TODAY, moves: vec![(X, G), (Y, BE)] }
    }

    fn w_for_z() -> Act {
        Move { day: LATER, moves: vec![(W, UT), (Z, BE)] }
    }

    #[test]
    fn keeps_what_today_carried_in_and_sends_only_its_own_move() {
        let desk = seen(press(&[x_for_y(), w_for_z()]));
        assert_eq!(starters(&desk, LATER), [Some(X), Some(W)]);
        assert_eq!(tray(&desk), [(TODAY, vec![(X, BE, G), (Y, G, BE)]), (LATER, vec![(Z, UT, BE), (W, BE, UT)])]);
        // The day before it has only what today carries in, and the day after takes the new lineup.
        assert_eq!([1, 3].map(|d| starters(&desk, d)), [[Some(X), Some(Z)], [Some(X), Some(W)]]);
    }

    #[test]
    fn a_carried_player_can_go_back_to_his_own_spot_and_stays_there() {
        let carried = seen(press(&[x_for_y()]));
        let back = carried.moves[&LATER][&Y].iter().find(|t| t.slot == G).expect("Y may take G back");
        assert_eq!((back.with, &back.moves), (Some(X), &vec![(Y, G), (X, BE)]));

        let choices = press(&[x_for_y(), Move { day: LATER, moves: back.moves.clone() }]);
        assert!(choices.held.contains(&LATER));
        let desk = seen(choices);
        assert_eq!([1, LATER, 3].map(|d| starters(&desk, d)[0]), [Some(X), Some(Y), Some(Y)]);
        assert_eq!(tray(&desk)[1], (LATER, vec![(X, G, BE), (Y, BE, G)]));
    }

    #[test]
    fn a_move_taken_back_leaves_it_following_today_again() {
        for undo in [Unmove { day: LATER, player: W }, Clear { day: LATER }, {
            Move { day: LATER, moves: vec![(Z, UT), (W, BE)] }
        }] {
            let choices = press(&[x_for_y(), w_for_z(), undo]);
            assert!(choices.held.is_empty() && !choices.staged.contains_key(&LATER));
        }
        let desk = seen(press(&[x_for_y(), w_for_z(), Unmove { day: LATER, player: W }, Clear { day: TODAY }]));
        assert_eq!((starters(&desk, LATER), desk.tray.len()), ([Some(Y), Some(Z)], 0));
    }

    #[test]
    fn a_day_with_its_own_move_goes_as_shown_when_today_changes_after_it() {
        let desk = seen(press(&[w_for_z(), x_for_y()]));
        assert_eq!(starters(&desk, LATER), [Some(Y), Some(W)]);
        assert_eq!(tray(&desk)[1], (LATER, vec![(X, G, BE), (Y, BE, G), (Z, UT, BE), (W, BE, UT)]));
    }

    /// The same week with X out on the bench and Y well on IR; `now` is a time of the first day.
    fn ir_week(now: (u32, u32), own: &[usize]) -> (Facts, DeskFacts) {
        let mut week = facts();
        for (day, b) in week.boards.iter_mut().flatten().enumerate() {
            let b = b.as_mut().expect("a board");
            b.first_game_time_et = Some("19:00".into());
            b.slot_counts.insert(IR.to_string(), 1);
            for p in &mut b.players {
                p.eligible_slot_ids.push(IR);
                p.injured = p.player_id == X;
                match p.player_id {
                    Y => p.lineup_slot_id = IR,
                    // A lineup of the day's own
                    Z if own.contains(&day) => p.lineup_slot_id = BE,
                    _ => {}
                }
            }
        }
        let at = chrono::NaiveDate::from_ymd_opt(2026, 11, 9).unwrap().and_hms_opt(now.0, now.1, 0);
        (week, DeskFacts { now: at, ..Default::default() })
    }

    const TIP: (u32, u32) = (19, 0);

    /// What the tray says of each day after these presses.
    fn said((week, desk): (Facts, DeskFacts), acts: &[Act]) -> Vec<(usize, Vec<Sent>, Vec<String>)> {
        let choices = acts.iter().fold(Choices::default(), |c, act| apply(&Desk::new(&week, &desk, c), act).choices);
        let view = view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).expect("a desk");
        let problems: Vec<_> = view.tray.iter().map(|t| t.problems.clone()).collect();
        tray(&view).into_iter().zip(problems).map(|((day, moves), why)| (day, moves, why)).collect()
    }

    fn x_to_ir(day: usize) -> Act {
        Move { day, moves: vec![(X, IR), (Y, BE)] }
    }

    #[test]
    fn a_move_to_ir_waits_for_the_games_of_the_day_before() {
        let swap = vec![(X, BE, IR), (Y, IR, BE)];
        let say = |now, day| said(ir_week(now, &[]), &[x_to_ir(day)]).remove(0);
        assert_eq!(say((12, 0), TODAY), (TODAY, swap.clone(), vec![]));
        let waits = |dow, whose| vec![format!("ESPN takes no IR move for {dow} until {whose}'s games have started")];
        assert_eq!(say((12, 0), 1), (1, swap.clone(), waits("Tue", "today")));
        assert_eq!(say(TIP, 1), (1, swap.clone(), vec![]));
        assert_eq!(say(TIP, LATER), (LATER, swap.clone(), waits("Wed", "Tue")));

        let (mut week, desk) = ir_week(TIP, &[]);
        week.boards.as_mut().unwrap()[1].as_mut().unwrap().first_game_time_et = None;
        let why = said((week, desk), &[x_to_ir(LATER)]).remove(0).2;
        assert_eq!(why, vec!["ESPN takes an IR move for Wed only on that day"]);
    }

    #[test]
    fn a_week_to_come_asks_for_its_first_day_only_when_that_isnt_tomorrow() {
        let ask = |day: (u32, u32), on: usize| {
            let (mut week, _) = ir_week(TIP, &[]);
            week.today_day = None;
            let at = chrono::NaiveDate::from_ymd_opt(2026, 11, day.0).unwrap().and_hms_opt(day.1, 0, 0);
            said((week, DeskFacts { now: at, ..Default::default() }), &[x_to_ir(on)]).remove(0).2
        };
        // Tuesday's lineup, asked on Monday (and at 2 AM, ESPN's Monday still) and on Sunday.
        assert_eq!((ask((9, 20), 1), ask((10, 2), 1)), (vec![], vec![]));
        assert_eq!(ask((8, 20), 1), vec!["ESPN takes no IR move for Tue until Mon's games have started"]);
    }

    #[test]
    fn a_move_to_ir_reaches_the_days_after_it() {
        // Wednesday has a lineup of its own, with Z on the bench; its plan, made first, has X there and Y on IR.
        let start_z = Move { day: LATER, moves: vec![(Z, UT)] };
        let week = || ir_week(TIP, &[LATER]);
        let swap = vec![(X, BE, IR), (Y, IR, BE)];
        let both = said(week(), &[start_z.clone(), x_to_ir(1)]);
        assert_eq!(both, vec![(1, swap.clone(), vec![]), (LATER, vec![(Z, BE, UT)], vec![])]);
        // The same swap staged there too asks nothing of ESPN that Tuesday's doesn't.
        let twice = said(week(), &[x_to_ir(1), x_to_ir(LATER)]);
        assert_eq!(twice, vec![(1, swap.clone(), vec![])]);
        // A day held whole keeps to its plan, but for IR.
        let held = said(ir_week(TIP, &[]), &[Move { day: LATER, moves: vec![(W, G)] }, x_to_ir(1)]);
        assert_eq!(held, vec![(1, swap, vec![]), (LATER, vec![(W, BE, G)], vec![])]);
    }

    #[test]
    fn the_days_after_an_ir_move_show_it() {
        let shown = |(week, desk): (Facts, DeskFacts), acts: &[Act]| {
            let choices =
                acts.iter().fold(Choices::default(), |c, act| apply(&Desk::new(&week, &desk, c), act).choices);
            let view = view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None);
            let view = view.expect("a desk");
            (starters(&view, LATER), tray(&view).into_iter().filter(|(day, _)| *day == LATER).collect::<Vec<_>>())
        };
        let put = |day, id, slot| Move { day, moves: vec![(id, slot)] };
        // Wednesday starts X, staged here or set on ESPN. Tuesday's swap leaves his spot open.
        let (mut week, desk) = ir_week(TIP, &[]);
        let staged = shown((week.clone(), desk.clone()), &[put(LATER, X, G), x_to_ir(1)]);
        assert_eq!(staged, ([None, Some(Z)], vec![]));
        let wednesday = week.boards.as_mut().unwrap()[LATER].as_mut().unwrap();
        wednesday.players.iter_mut().filter(|p| p.player_id == X).for_each(|p| p.lineup_slot_id = G);
        assert_eq!(shown((week, desk), &[x_to_ir(1)]), ([None, Some(Z)], vec![]));

        // Who Wednesday's plan puts on IR finds X there too.
        let (mut week, desk) = ir_week(TIP, &[]);
        week.boards
            .iter_mut()
            .flatten()
            .flatten()
            .flat_map(|b| &mut b.players)
            .for_each(|p| p.injured |= p.player_id == W);
        let w_to_ir = Move { day: LATER, moves: vec![(W, IR), (Y, BE)] };
        let both = said((week, desk), &[w_to_ir, x_to_ir(1)]);
        assert!(both[1].2.iter().any(|why| why.contains("IR would hold 2 players")), "{both:?}");
        // And nothing there takes him off IR.
        let (week, desk) = ir_week(TIP, &[]);
        let choices = apply(&Desk::new(&week, &desk, Choices::default()), &x_to_ir(1)).choices;
        let offered = view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).unwrap().moves;
        assert!(offered[&1].contains_key(&X) && !offered[&LATER].contains_key(&X));

        // Y comes off IR to start on Tuesday. On Wednesday he keeps the spot, unless its plan has W there.
        let y_starts = Move { day: 1, moves: vec![(X, IR), (Y, G)] };
        let kept = shown(ir_week(TIP, &[]), &[put(LATER, Z, BE), y_starts.clone()]);
        assert_eq!(kept, ([Some(Y), None], vec![(LATER, vec![(Z, UT, BE)])]));
        let (starts, moves) = shown(ir_week(TIP, &[]), &[put(LATER, W, G), y_starts]);
        assert_eq!((starts, moves[0].1.len()), ([Some(W), Some(Z)], 2));
        assert!(moves[0].1.contains(&(Y, G, BE)) && moves[0].1.contains(&(W, BE, G)), "{moves:?}");
    }

    /// The week as ESPN has it once X is on IR and Y off it from Tuesday.
    fn swapped(mut week: Facts) -> Facts {
        for board in week.boards.iter_mut().flatten().skip(1).flatten() {
            for p in &mut board.players {
                p.lineup_slot_id =
                    [(X, IR), (Y, BE)].iter().find(|m| m.0 == p.player_id).map_or(p.lineup_slot_id, |m| m.1);
            }
        }
        week
    }

    #[test]
    fn a_plan_made_before_an_ir_move_keeps_to_it_after_the_send() {
        let (week, desk) = ir_week(TIP, &[]);
        let press = |week: &Facts, choices, act: &Act| apply(&Desk::new(week, &desk, choices), act).choices;
        let all = |acts: &[Act]| acts.iter().fold(Choices::default(), |c, act| press(&week, c, act));
        let shown = |week: Facts, choices| {
            let desk = desk.clone();
            tray(&view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).expect("a desk"))
        };
        let start_w = Move { day: LATER, moves: vec![(W, G)] };
        let sent = |days: &[usize]| Act::Sent { days: days.to_vec(), drops: vec![], add: false };

        // Wednesday was planned first. Tuesday goes out alone.
        let staged = all(&[start_w.clone(), x_to_ir(1)]);
        let after = swapped(week.clone());
        let left = press(&after, staged.clone(), &sent(&[1]));
        assert_eq!(shown(after.clone(), left), vec![(LATER, vec![(W, BE, G)])]);
        // Y off IR on Tuesday, and then the whole swap from today's lineup: nothing is left to send.
        let y_back = Move { day: 1, moves: vec![(Y, BE)] };
        let left = press(&after, all(&[y_back, x_to_ir(TODAY)]), &sent(&[TODAY]));
        assert_eq!(shown(after, left), vec![]);
        // Taken back instead, it goes from Wednesday too.
        let left = press(&week, staged, &Clear { day: 1 });
        assert_eq!(shown(week.clone(), left), vec![(LATER, vec![(W, BE, G)])]);
    }

    #[test]
    fn an_ir_move_taken_back_leaves_the_days_after_as_they_were() {
        let (mut week, desk) = ir_week(TIP, &[]);
        week.boards.iter_mut().flatten().flatten().flat_map(|b| &mut b.players).for_each(|p| {
            p.lineup_slot_id = [(X, G), (Y, IR), (Z, UT), (W, BE)].iter().find(|s| s.0 == p.player_id).unwrap().1
        });
        let seen = |choices| {
            let (week, desk) = (week.clone(), desk.clone());
            let view = view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).unwrap();
            (starters(&view, LATER), tray(&view), view.choices.before_ir)
        };
        let press = |choices, act: &Act| apply(&Desk::new(&week, &desk, choices), act).choices;
        let swap = Move { day: 1, moves: vec![(X, IR), (Y, G)] };
        let plans = [
            vec![(W, UT), (Z, BE)], // X stays where ESPN has him
            vec![(X, UT), (Z, G)],  // X has a place of the plan's own
            vec![(X, BE), (W, G)],  // X sits
            vec![(X, BE)],          // and leaves his spot open
            vec![(Y, BE)],          // Y comes off IR there too
        ];
        for moves in plans {
            let planned = press(Choices::default(), &Move { day: LATER, moves: moves.clone() });
            let with_it = press(planned.clone(), &swap);
            assert_ne!(seen(with_it.clone()), seen(planned.clone()));
            let one_by_one = [X, Y].map(|player| Unmove { day: 1, player });
            // X on Tuesday's bench for now, while Y has his spot
            let sat = [Move { day: 1, moves: vec![(X, BE)] }, Clear { day: 1 }];
            for back in [vec![Clear { day: 1 }], one_by_one.to_vec(), sat.to_vec()] {
                let left = back.iter().fold(with_it.clone(), press);
                assert_eq!(seen(left), seen(planned.clone()), "{moves:?}, {back:?}");
            }
        }
        // Planned with the move in it, the day has neither half of it left.
        let after_it = press(press(Choices::default(), &swap), &Move { day: LATER, moves: vec![(W, UT), (Z, BE)] });
        let left = seen(press(after_it, &Clear { day: 1 }));
        assert_eq!(left, ([Some(X), Some(W)], vec![(LATER, vec![(Z, UT, BE), (W, BE, UT)])], Default::default()));
    }

    /// The player chosen for IR on Tuesday is changed after Wednesday was planned. UT takes two here.
    #[test]
    fn who_waits_for_his_place_has_it_when_the_ir_move_that_filled_it_is_taken_back() {
        let week_of = |slots: [(i64, i64); 4]| {
            let (mut week, desk) = ir_week(TIP, &[]);
            for b in week.boards.iter_mut().flatten().flatten() {
                b.slot_counts.insert(UT.to_string(), 2);
                b.slots.iter_mut().filter(|s| s.slot_id == UT).for_each(|s| s.count = 2);
                b.players.iter_mut().for_each(|p| {
                    (p.lineup_slot_id, p.injured) =
                        (slots.iter().find(|s| s.0 == p.player_id).unwrap().1, p.player_id != Y)
                });
            }
            (week, desk)
        };
        // What the answer to a press has staged. Asked again, it is the same.
        let press = |(week, desk): &(Facts, DeskFacts), choices, act: &Act| {
            let left = Desk::new(week, desk, apply(&Desk::new(week, desk, choices), act).choices).choices;
            assert_eq!(Desk::new(week, desk, left.clone()).choices, left);
            left
        };
        let all = |of: &(Facts, DeskFacts), acts: &[Act]| acts.iter().fold(Choices::default(), |c, a| press(of, c, a));
        let wednesday = |choices: Choices| [X, Y, Z, W].map(|id| choices.staged[&LATER][&id]);
        let on = |day, moves: &[(i64, i64)]| Move { day, moves: moves.to_vec() };

        // Z instead of X, who has his spot back: as if it had been Z from the start.
        let of = week_of([(X, UT), (Y, IR), (Z, UT), (W, BE)]);
        let plan = on(LATER, &[(W, G)]);
        let z_to_ir = on(1, &[(Z, IR), (Y, UT)]);
        let changed = all(&of, &[plan.clone(), on(1, &[(X, IR), (Y, UT)]), on(1, &[(Z, IR), (X, UT)])]);
        assert_eq!(wednesday(changed), [UT, UT, IR, G]);
        assert_eq!(wednesday(all(&of, &[plan.clone(), z_to_ir])), [UT, UT, IR, G]);

        // W instead of X, who sits: a spot that the user opens on Wednesday isn't his, and Y's is once Y is back on IR.
        let waits = all(&of, &[plan, on(1, &[(X, IR), (Y, UT)]), on(1, &[(W, IR), (X, BE)])]);
        assert_eq!(wednesday(waits.clone()), [BE, UT, UT, IR]);
        let opened = press(&of, waits.clone(), &on(LATER, &[(Z, BE)]));
        assert_eq!(wednesday(opened), [BE, UT, BE, IR]);
        assert_eq!(wednesday(press(&of, waits.clone(), &Clear { day: 1 })), [UT, IR, UT, G]);
        // Seated by hand, he waits no more.
        let seated = press(&of, waits, &on(LATER, &[(X, G)]));
        assert_eq!(wednesday(press(&of, seated, &Clear { day: 1 })), [G, IR, UT, BE]);

        // Z instead of X, who plays in Z's spot on Tuesday. Once that is sent it is X's own, and still not Wednesday's.
        let of = week_of([(X, G), (Y, IR), (Z, UT), (W, BE)]);
        let acts = [on(LATER, &[(W, UT)]), on(1, &[(X, IR), (Y, G)]), on(1, &[(Z, IR), (X, UT)])];
        let waits = all(&of, &acts);
        assert_eq!(wednesday(waits.clone()), [BE, G, IR, UT]);
        let mut after = week_of([(X, UT), (Y, G), (Z, IR), (W, BE)]);
        after.0.boards.as_mut().unwrap()[TODAY] = of.0.boards.as_ref().unwrap()[TODAY].clone();
        let sent = press(&after, waits, &Act::Sent { days: vec![1], drops: vec![], add: false });
        assert_eq!(wednesday(sent), [BE, G, IR, UT]);
    }

    #[test]
    fn who_comes_off_ir_the_evening_before_has_his_seat_on_the_days_that_take_that_lineup() {
        // ESPN has a lineup of Wednesday's own, with G open like every day's.
        let later = |own: &[usize], day| {
            let (week, desk) = ir_week(TIP, own);
            let act = Move { day, moves: vec![(X, IR), (Y, G)] };
            let choices = apply(&Desk::new(&week, &desk, Choices::default()), &act).choices;
            let view = view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).unwrap();
            (starters(&view, LATER)[0], tray(&view).len())
        };
        assert_eq!(later(&[], 1), (Some(Y), 1));
        assert_eq!(later(&[LATER], 1), (None, 1));
    }

    #[test]
    fn a_day_planned_on_an_ir_move_waits_with_it() {
        let start_w = Move { day: 3, moves: vec![(W, G)] };
        let tray = said(ir_week((12, 0), &[]), &[x_to_ir(1), start_w.clone()]);
        assert_eq!(
            tray[1],
            (3, vec![(W, BE, G)], vec!["This lineup has Tue's IR move in it, which can't be sent yet".into()])
        );
        assert!(said(ir_week(TIP, &[]), &[x_to_ir(1), start_w])[1].2.is_empty());
    }

    #[test]
    fn who_goes_to_ir_this_evening_keeps_his_spot_tonight() {
        // X plays tonight at UT, in Z's place.
        let evening = |started: bool, now| {
            let (mut week, desk) = ir_week(now, &[]);
            for p in &mut week.boards.as_mut().unwrap()[TODAY].as_mut().unwrap().players {
                match p.player_id {
                    X => (p.lineup_slot_id, p.game_started, p.locked) = (UT, started, started),
                    Z => p.lineup_slot_id = BE,
                    _ => {}
                }
            }
            (week, desk)
        };
        let seen = |(week, desk): (Facts, DeskFacts), choices| {
            view(&DeskRequest { week, desk, choices, act: None, look: Look::default() }, None).expect("a desk")
        };
        let (week, desk) = evening(true, TIP);
        let choices = apply(&Desk::new(&week, &desk, Choices::default()), &x_to_ir(TODAY)).choices;
        let view = seen((week, desk), choices);
        assert_eq!(tray(&view), vec![(TODAY, vec![(X, UT, IR), (Y, IR, BE)])]);
        assert!(view.tray[0].problems.is_empty());
        assert_eq!(starters(&view, TODAY)[1], Some(X));
        assert!(view.moves[&TODAY][&W].iter().all(|t| t.slot != UT), "{:?}", view.moves[&TODAY][&W]);

        // Staged before the tip with somebody in his spot, it can't go out after it.
        let both = Move { day: TODAY, moves: vec![(X, IR), (Y, BE), (Z, UT)] };
        let why = |now| said(evening(false, now), std::slice::from_ref(&both))[0].2.clone();
        assert_eq!(why((12, 0)), Vec::<String>::new());
        assert_eq!(why(TIP), vec!["P1 goes to IR from tomorrow and has the UT spot until then"]);
        let later = Move { day: 3, moves: vec![(W, G)] };
        let rests = &said(evening(false, TIP), &[both, later])[1].2;
        assert_eq!(rests, &["This lineup has Mon's IR move in it, which can't be sent yet"]);
    }

    #[test]
    fn a_move_back_to_ir_waits_whatever_an_earlier_day_did() {
        // ESPN has X on IR on Tuesday alone, and each day is set the other way round.
        let (mut week, desk) = ir_week(TIP, &[]);
        week.boards.iter_mut().flatten().flatten().flat_map(|b| &mut b.players).for_each(|p| p.injured = true);
        for p in &mut week.boards.as_mut().unwrap()[1].as_mut().unwrap().players {
            p.lineup_slot_id =
                [(X, IR), (Y, BE)].into_iter().find(|m| m.0 == p.player_id).map_or(p.lineup_slot_id, |m| m.1);
        }
        let back = Move { day: 1, moves: vec![(X, BE), (Y, IR)] };
        let tray = said((week, desk), &[x_to_ir(TODAY), back, x_to_ir(LATER)]);
        let why: Vec<(usize, usize)> = tray.iter().map(|(day, _, why)| (*day, why.len())).collect();
        assert_eq!(why, vec![(TODAY, 0), (1, 0), (LATER, 1)], "{tray:?}");
    }

    #[test]
    fn an_unknown_free_agent_leaves_the_add_in_the_tray_alone() {
        let week = facts();
        let known = FreeAgent { player_id: 90, ..Default::default() };
        let desk = DeskFacts { free_agents: vec![known], ..Default::default() };
        let pick = |player, drop| Some(AddPick { player, drop, ..Default::default() });
        let kept = Choices { add: pick(90, Some(X)), ..Default::default() };
        let after = |pick| apply(&Desk::new(&week, &desk, kept.clone()), &Act::Add { pick }).choices.add;
        assert_eq!(after(pick(91, None)), kept.add);
        assert_eq!(after(pick(90, Some(Y))), pick(90, Some(Y)));
        assert_eq!(after(None), None);
    }

    #[test]
    fn a_send_lets_go_only_of_the_drops_it_names() {
        // Y left with the add and ESPN refused X's drop: the roster read since is full, so the add on it
        // would ride on X now.
        let mut week = facts();
        for board in week.boards.iter_mut().flatten().flatten() {
            board.slots.iter_mut().filter(|s| s.slot_id == BE).for_each(|s| s.count = 2);
        }
        let desk =
            DeskFacts { free_agents: vec![FreeAgent { player_id: 90, ..Default::default() }], ..Default::default() };
        let add = Some(AddPick { player: 90, ..Default::default() });
        let read = Desk::new(&week, &desk, Choices { drops: vec![X, Y], add, ..Default::default() });
        assert_eq!(read.paired, Some(X));
        let after = apply(&read, &Act::Sent { days: vec![], drops: vec![Y], add: true }).choices;
        assert_eq!((after.drops, after.add), (vec![X], None));
    }

    #[test]
    fn a_finished_day_without_a_record_never_shows_what_is_staged_for_today() {
        let with = |act: Option<Act>| {
            let (week, desk, choices, look) =
                (facts_on(LATER), DeskFacts::default(), Choices::default(), Look::default());
            view(&DeskRequest { week, desk, choices, act, look }, None).expect("a desk")
        };
        let seated = |view: &DeskView, day: usize| -> Vec<Option<i64>> {
            view.grid.lineups.seats[day].iter().map(|s| s.as_ref().map(|s| s.player_id)).collect()
        };
        let (espn, staged) = (with(None), with(Some(Move { day: LATER, moves: vec![(W, G), (Y, BE)] })));
        assert_eq!((starters(&espn, LATER), starters(&staged, LATER)), ([Some(Y), Some(Z)], [Some(W), Some(Z)]));
        // Nor does it change the order of who sat
        assert_eq!([0, 1].map(|day| seated(&staged, day)), [0, 1].map(|day| seated(&espn, day)));
    }

    #[test]
    fn with_nothing_carried_in_its_moves_are_staged_as_they_are() {
        let choices = press(&[w_for_z()]);
        assert_eq!(choices.staged, BTreeMap::from([(LATER, Staged::from([(W, UT), (Z, BE)]))]));
        assert!(choices.held.is_empty());
    }
}

/// A board with these spots and players.
fn board(slots: &[(i64, i64)], players: Vec<LineupPlayer>) -> LineupState {
    LineupState {
        nba_date: Some("2026-11-10".into()),
        players,
        slots: slots
            .iter()
            .map(|&(slot_id, count)| LineupSlotDef { slot_id, slot: format!("S{slot_id}"), count })
            .collect(),
        slot_counts: slots.iter().map(|&(id, count)| (id.to_string(), count)).collect(),
        can_write: true,
        ..Default::default()
    }
}

fn seated(id: i64, slot: i64, eligible: &[i64], avg: f64) -> LineupPlayer {
    LineupPlayer {
        player_id: id,
        name: format!("P{id}"),
        lineup_slot_id: slot,
        eligible_slot_ids: eligible.iter().copied().chain([BE]).collect(),
        avg_points: avg,
        ..Default::default()
    }
}

fn hurt(p: LineupPlayer) -> LineupPlayer {
    LineupPlayer { injured: true, injury_status: Some("OUT".into()), ..p }
}

fn after(b: &LineupState, staged: &Staged) -> BTreeMap<i64, i64> {
    b.players.iter().map(|p| (p.player_id, *staged.get(&p.player_id).unwrap_or(&p.lineup_slot_id))).collect()
}

mod todays_moves {
    use super::*;
    use fantasy::desk::today::{stage_row, unstage_row, Row, RowMove};

    fn row(id: &str, kind: &str, moves: &[(i64, i64)]) -> Row {
        let moves = moves.iter().map(|&(player_id, to_slot_id)| RowMove { player_id, to_slot_id }).collect();
        Row { id: id.into(), kind: kind.into(), moves, ..Default::default() }
    }

    #[test]
    fn one_taken_back_leaves_another_that_still_fits() {
        // Player 1 starts, out; 2 takes his spot, and 1 goes to IR or the bench for it.
        let players = vec![hurt(seated(1, UT, &[UT, IR], 10.0)), seated(2, BE, &[UT], 20.0)];
        let b = board(&[(UT, 1), (BE, 3), (IR, 1)], players);
        let to_ir = row("ir", "ir_in", &[(1, IR)]);
        let start = |also: &[(i64, i64)]| row("start", "start", &[&[(2, UT)], also].concat());
        let left = |start: Row| {
            let staged = [&to_ir, &start].iter().fold(Staged::new(), |s, r| stage_row(&b, &s, r));
            assert_eq!(staged, Staged::from([(1, IR), (2, UT)]));
            unstage_row(&b, &staged, &to_ir, &[to_ir.clone(), start])
        };
        assert_eq!(left(start(&[(1, BE)])), Staged::from([(1, BE), (2, UT)]));
        // With 1 back in the spot, a start that doesn't bench him has no room.
        assert_eq!(left(start(&[])), Staged::new());
    }
}

mod open_spots_filled {
    use super::*;
    use autoslot::{best_day_staging, fill_open_spots, idle_today};

    fn plays(p: LineupPlayer) -> LineupPlayer {
        LineupPlayer { has_game_today: true, ..p }
    }

    #[test]
    fn they_take_bench_players_who_do_not_play_the_healthy_first() {
        let b = board(
            &[(PG, 1), (G, 1), (UT, 1), (BE, 6), (IR, 1)],
            vec![
                plays(seated(10, PG, &[PG, G, UT], 10.0)),
                seated(11, BE, &[G, UT], 20.0),
                hurt(seated(12, BE, &[G, UT], 40.0)),
                seated(13, BE, &[G, UT], 30.0),
                plays(seated(14, BE, &[G, UT], 10.0)),
                hurt(seated(15, IR, &[G, UT, IR], 10.0)),
                LineupPlayer { locked: true, ..seated(16, BE, &[G, UT], 10.0) },
            ],
        );
        let out = after(&b, &fill_open_spots(&b, &Staged::new(), idle_today));
        assert_eq!(BTreeSet::from([out[&11], out[&13]]), BTreeSet::from([G, UT]));
        assert_eq!([out[&10], out[&12], out[&14], out[&15], out[&16]], [PG, BE, BE, IR, BE]);
    }

    #[test]
    fn the_hurt_fill_a_spot_nobody_healthy_can() {
        let players = vec![seated(20, BE, &[G, UT], 10.0), hurt(seated(21, BE, &[G, UT], 10.0))];
        let b = board(&[(G, 1), (UT, 1), (BE, 6)], players);
        let out = after(&b, &fill_open_spots(&b, &Staged::new(), idle_today));
        assert_eq!(BTreeSet::from([out[&20], out[&21]]), BTreeSet::from([G, UT]));
    }

    #[test]
    fn a_starter_shifts_only_when_it_makes_room() {
        let shift =
            board(&[(PG, 1), (UT, 1), (BE, 6)], vec![seated(30, UT, &[PG, UT], 10.0), seated(31, BE, &[UT], 10.0)]);
        let out = after(&shift, &fill_open_spots(&shift, &Staged::new(), idle_today));
        assert_eq!(out, BTreeMap::from([(30, PG), (31, UT)]));

        let stay = board(
            &[(PG, 1), (G, 1), (UT, 1), (BE, 6)],
            vec![seated(40, UT, &[G, UT], 10.0), seated(41, G, &[G, UT], 10.0), seated(42, BE, &[PG], 10.0)],
        );
        assert_eq!(fill_open_spots(&stay, &Staged::new(), idle_today), Staged::from([(42, PG)]));
    }

    #[test]
    fn a_full_lineup_is_left_alone_and_a_staged_bench_opens_a_spot() {
        let b = board(
            &[(G, 1), (UT, 1), (BE, 6)],
            vec![seated(50, G, &[G, UT], 10.0), plays(seated(51, UT, &[G, UT], 10.0)), seated(52, BE, &[G, UT], 10.0)],
        );
        assert_eq!(fill_open_spots(&b, &Staged::new(), idle_today), Staged::new());
        let out = after(&b, &fill_open_spots(&b, &Staged::from([(51, BE)]), idle_today));
        assert_eq!(out, BTreeMap::from([(50, G), (51, BE), (52, UT)]));
    }

    #[test]
    fn a_later_day_starts_whoever_that_nights_prices_rank_highest() {
        let players = [1, 2, 3].map(|id| seated(id, if id == 1 { G } else { BE }, &[G, UT], 0.0));
        let b = board(&[(G, 1), (UT, 1), (BE, 3)], players.to_vec());
        let starters = |prices: [Option<f64>; 3]| {
            let player = |(i, avg): (usize, f64)| SourcePlayer {
                day_avg: Some(vec![None, prices[i]]),
                games: vec![None, Some(game(GameStatus::Scheduled, None))],
                ..mine(i as i64 + 1, avg)
            };
            let players = [30.0, 20.0, 10.0].into_iter().enumerate().map(player).collect();
            let out = after(&b, &best_day_staging(&b, &source(Some(0), players, vec![]), 1, &HashSet::new()));
            out.into_iter().filter(|&(_, slot)| slot != BE).map(|(id, _)| id).collect::<Vec<_>>()
        };
        // The best per game is priced low that night (a likely rest); without prices he starts.
        assert_eq!(starters([Some(4.0), Some(21.0), Some(12.0)]), [2, 3]);
        assert_eq!(starters([None; 3]), [1, 2]);
        // One who would cost points leaves his spot open, whoever's it is now.
        assert_eq!(starters([Some(-1.0), Some(-2.0), Some(12.0)]), [3]);
    }

    #[test]
    fn a_player_out_now_starts_a_later_day_only_when_he_is_ruled_in_for_it() {
        let b = board(&[(G, 1), (BE, 3)], vec![hurt(seated(1, BE, &[G], 0.0)), seated(2, BE, &[G], 0.0)]);
        let starter = |ruling: Option<Ruling>| {
            let later = |ruling| vec![None, Some(DayGame { ruling, ..game(GameStatus::Scheduled, None) })];
            let players = vec![
                SourcePlayer { games: later(ruling), ..mine(1, 30.0) },
                SourcePlayer { games: later(None), ..mine(2, 10.0) },
            ];
            let out = after(&b, &best_day_staging(&b, &source(Some(0), players, vec![]), 1, &HashSet::new()));
            out.into_iter().find(|&(_, slot)| slot == G).map(|(id, _)| id)
        };
        let back = Ruling {
            verdict: "available".into(),
            decided_by: None,
            reason: None,
            expected_return: None,
            changed_at: None,
        };
        assert_eq!([starter(Some(back)), starter(None)], [Some(1), Some(2)]);
    }
}

mod the_market {
    use super::*;
    use market::{drop_candidates, open_spots, ranking_drops, strip, FreeAgent, Gain, Strip, TeamGame, Worth};

    fn free_agent(game_days: &[usize], live_values: Option<&[f64]>) -> FreeAgent {
        FreeAgent {
            player_id: 900,
            name: "Free".into(),
            team: "OKC".into(),
            valid_positions: vec!["SG".into(), "SF".into()],
            avg_points_last_n: Some(25.0),
            avg_points_season: 22.0,
            game_days: game_days.to_vec(),
            live_values: live_values.map(<[f64]>::to_vec),
            ..Default::default()
        }
    }

    #[test]
    fn he_is_worth_the_asked_for_nights_price_else_his_games_left_averaged() {
        let priced = free_agent(&[2, 4], Some(&[12.0, 30.0]));
        let live = |value| Worth { value, live: true };
        assert_eq!(priced.worth(Some(2), None), live(12.0));
        assert_eq!(priced.worth(Some(3), None), live(21.0));
        assert_eq!(priced.worth(None, None), live(21.0));
        // Only the games a pickup reaches; none left, his recent average.
        assert_eq!(priced.worth(None, Some(3)), live(30.0));
        assert_eq!(priced.worth(None, Some(5)), Worth { value: 25.0, live: false });
        // Priced for other days than he plays: not priced.
        assert_eq!(free_agent(&[2, 4], Some(&[30.0])).worth(None, None), Worth { value: 25.0, live: false });
    }

    #[test]
    fn on_the_grid_each_game_carries_its_own_price_from_the_day_his_add_counts() {
        let days = week(Some(1));
        let schedule =
            [TeamGame { date: "2026-11-11".into(), home: false, opponent: "DEN".into(), status: "scheduled".into() }];
        let p = free_agent(&[1, 2, 4], Some(&[9.0, 12.0, 30.0])).on_grid(Sport::Nba, &days, &schedule, Some(2));
        assert_eq!(
            p.games.iter().map(Option::is_some).collect::<Vec<_>>(),
            [false, false, true, false, true, false, false]
        );
        assert_eq!(p.games[2].as_ref().unwrap().opp.as_deref(), Some("@ DEN"));
        let prices = p.day_avg.unwrap();
        assert_eq!((prices[2], prices[4]), (Some(12.0), Some(30.0)));
        assert_eq!(p.avg, 17.0);
    }

    #[test]
    fn a_gain_is_the_week_with_the_move_less_the_week_without_it() {
        let mut base = grid(week(Some(1)), vec![]);
        base.you = [40.0, 30.0, 20.0, 10.0, 0.0, 0.0, 0.0].map(|p| total(None, p)).to_vec();
        base.projected.you = 100.0;
        let mut after = base.clone();
        after.you[2].projected = Some(45.5);
        after.you[3].projected = Some(5.0);
        after.projected.you = 120.5;
        let gain = Gain::of(&base.finish(), &after.finish(), Some(7));
        assert_eq!((gain.drop, gain.week), (Some(7), 20.5));
        assert_eq!(gain.by_day, [0.0, 0.0, 25.5, -5.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_best_is_the_asked_for_days_then_the_weeks() {
        let gain = |drop, week, tuesday| Gain { drop: Some(drop), week, by_day: vec![0.0, tuesday] };
        let best = |day| {
            let mut gains = [gain(1, 10.0, 5.0), gain(2, 12.0, 2.0)];
            gains.sort_by(|a, b| Gain::best_first(a, b, day));
            gains[0].drop
        };
        assert_eq!((best(None), best(Some(1))), (Some(2), Some(1)));
    }

    #[test]
    fn the_drops_offered_are_the_cheapest_over_the_season_never_one_on_ir_or_kept() {
        let player = |id, avg, season| SourcePlayer { season, ..mine(id, avg) };
        // 1 has had a slow fortnight; 3 has no season price and is weighed on his average.
        let players = vec![
            player(1, 5.0, Some(40.0)),
            player(2, 20.0, Some(15.0)),
            player(3, 18.0, None),
            player(4, 1.0, Some(1.0)),
        ];
        let source = source(Some(1), players, vec![]);
        let b = board(&[(BE, 5), (IR, 1)], vec![hurt(seated(4, IR, &[IR], 1.0))]);
        let offered = |k, kept: &[i64]| drop_candidates(&source, Some(&b), k, &kept.iter().copied().collect());
        assert_eq!(offered(5, &[]), [2, 3, 1]);
        assert_eq!(offered(2, &[2]), [3, 1]);
    }

    #[test]
    fn a_priced_row_assumes_one_drop_that_can_be_sent_an_unpriced_one_tries_them_all() {
        let (drops, held) = ([7, 8, 9], |ids: &[i64]| ids.iter().copied().collect::<BTreeSet<_>>());
        assert_eq!(ranking_drops(&drops, 1, false, &held(&[7])), [Some(7), Some(8), Some(9), None]);
        assert_eq!(ranking_drops(&drops, 0, true, &held(&[])), [Some(7)]);
        assert_eq!(ranking_drops(&drops, 0, true, &held(&[7])), [Some(8)]);
        assert_eq!(ranking_drops(&drops, 0, true, &held(&[7, 8, 9])), [Some(7)]);
        assert_eq!(ranking_drops(&drops, 2, true, &held(&[7])), [None]);
        assert!(ranking_drops(&[], 0, true, &held(&[])).is_empty());
    }

    #[test]
    fn a_strip_lights_the_games_that_land_in_an_open_spot() {
        let days = week(Some(1));
        let seats = days.iter().map(|d| {
            if d.index == 3 {
                [starts(1), starts(2), None, None]
            } else {
                [starts(1), None, sits(2), None]
            }
        });
        let open = open_spots(&grid(days.clone(), seats.collect()));
        assert_eq!(open, [0, 1, 1, 0, 1, 1, 1]);
        let fa = free_agent(&[1, 2, 3], None);
        assert_eq!(
            strip(&fa, &days, &open, Some(2))[..5],
            [Strip::None, Strip::Past, Strip::Open, Strip::Busy, Strip::None]
        );
    }
}

mod a_stream_lane {
    use super::*;
    use lanes::{
        lane_cells, lane_stretches, projected_player, Lane, LaneDay, LaneEvent, LanePlayer, LaneProjection, LaneState,
    };

    const HOLDER: i64 = 1;
    const A: i64 = 2;
    const B: i64 = 3;

    fn lp(id: i64) -> LanePlayer {
        LanePlayer { player_id: id, name: format!("P{id}"), ..Default::default() }
    }

    /// The projection from day `from` on, a player a day.
    fn projection(from: usize, players: &[i64]) -> Option<LaneProjection> {
        let mut prev = HOLDER;
        let day = |(i, &id): (usize, &i64)| {
            let switch = std::mem::replace(&mut prev, id) != id;
            LaneDay { nba_date: week(None)[from + i].date.clone(), player: lp(id), switch, value: 20.0 }
        };
        Some(LaneProjection { days: players.iter().enumerate().map(day).collect() })
    }

    fn event(action: &str, day: usize) -> LaneEvent {
        LaneEvent { action: action.into(), nba_date: Some(week(None)[day].date.clone()), ..Default::default() }
    }

    fn switch(day: usize, add: i64, status: &str) -> LaneEvent {
        LaneEvent { add: Some(lp(add)), pickup_status: Some(status.into()), ..event("switch", day) }
    }

    fn blocked(day: usize, add: i64, reason: &str) -> LaneEvent {
        LaneEvent { add: Some(lp(add)), reason: Some(reason.into()), ..event("blocked", day) }
    }

    /// A lane on the holder's spot, its events in the order they happened.
    fn lane(events: Vec<LaneEvent>, projection: Option<LaneProjection>) -> Lane {
        let events = events.into_iter().enumerate().map(|(i, e)| LaneEvent { id: i as i64, ..e }).collect();
        Lane { id: 7, status: "active".into(), holder: lp(HOLDER), original: lp(HOLDER), events, projection }
    }

    /// Each day's state, who holds the spot, and whether he takes it that day.
    fn cells(lane: &Lane) -> Vec<Option<(LaneState, i64, bool)>> {
        let cells = lane_cells(lane, &week(Some(1)));
        cells.into_iter().map(|c| c.map(|c| (c.state, c.player.player_id, c.switch))).collect()
    }

    /// Each run a free agent holds the spot: who, from, until.
    fn stretches(lane: &Lane) -> Vec<(i64, Option<usize>, Option<usize>)> {
        let days = week(Some(1));
        let out = lane_stretches(lane, &lane_cells(lane, &days), &days, |p, _| mine(p.player_id, 20.0));
        assert!(out.iter().all(|s| s.replaces == HOLDER));
        out.into_iter().map(|s| (s.player.id, s.from, s.until)).collect()
    }

    #[test]
    fn decided_days_come_from_its_events_the_rest_from_the_projection() {
        let events = vec![event("started", 1), event("keep", 1), switch(2, A, "executed")];
        let l = lane(events, projection(2, &[A, A, B, B, B]));
        assert_eq!(
            cells(&l)[..5],
            [
                None,
                Some((LaneState::Kept, HOLDER, false)),
                Some((LaneState::Made, A, true)),
                Some((LaneState::Projected, A, false)),
                Some((LaneState::Projected, B, true)),
            ]
        );
        assert_eq!(lane_cells(&l, &week(Some(1)))[2].as_ref().unwrap().value, Some(20.0));
    }

    #[test]
    fn a_switch_that_did_not_go_through_leaves_the_spots_player_and_says_why() {
        let missed = LaneEvent { detail: Some("No decision in time".into()), ..blocked(1, A, "missed") };
        let events = vec![missed, switch(2, A, "skipped"), blocked(2, A, "unavailable"), switch(3, B, "pending")];
        let l = lane(events, projection(3, &[B, B, B, B]));
        assert_eq!(
            cells(&l)[1..5],
            [
                Some((LaneState::Missed, HOLDER, false)),
                Some((LaneState::Failed, HOLDER, false)),
                Some((LaneState::Scheduled, B, true)),
                Some((LaneState::Projected, B, false)),
            ]
        );
        let told = lane_cells(&l, &week(Some(1)));
        let failed = told[2].as_ref().unwrap().failed.as_ref().unwrap();
        assert_eq!((failed.add.as_deref(), failed.reason.as_deref()), (Some("P2"), Some("unavailable")));
        assert_eq!(told[1].as_ref().unwrap().detail.as_deref(), Some("No decision in time"));
    }

    #[test]
    fn each_run_of_a_free_agents_days_previews_in_the_holders_place() {
        let runs = |from, players: &[i64]| stretches(&lane(vec![], projection(from, players)));
        assert_eq!(runs(1, &[HOLDER, A, A, HOLDER, B, B]), [(A, Some(2), Some(4)), (B, Some(5), None)]);
        // A day already played adds nothing, and a run ends with the projection.
        assert_eq!(runs(0, &[A, A, B]), [(A, Some(1), Some(2)), (B, Some(2), Some(3))]);
        assert!(stretches(&lane(vec![], None)).is_empty());
    }

    #[test]
    fn a_free_agent_who_comes_back_is_the_same_player_from_his_first_run_on() {
        let days = week(Some(1));
        let back = lane(vec![], projection(1, &[A, B, A]));
        let asked = std::cell::RefCell::new(Vec::new());
        lane_stretches(&back, &lane_cells(&back, &days), &days, |p, from| {
            asked.borrow_mut().push((p.player_id, from));
            mine(p.player_id, 20.0)
        });
        assert_eq!(asked.into_inner(), [(A, 1), (B, 2), (A, 1)]);
    }

    #[test]
    fn a_day_it_passed_on_keeps_the_spots_player_whatever_the_projection_said() {
        let runs = |event| stretches(&lane(vec![event], projection(2, &[A, A, A])));
        for passed in [switch(2, A, "failed"), blocked(2, A, "already_scheduled"), event("keep", 2)] {
            assert_eq!(runs(passed), [(A, Some(3), Some(5))]);
        }
        assert_eq!(runs(switch(2, A, "pending")), [(A, Some(2), Some(5))]);
    }

    #[test]
    fn a_free_agent_the_pool_does_not_list_plays_the_days_he_adds_something() {
        let mut ahead = projection(2, &[A, A, B]).unwrap();
        ahead.days[1].value = 0.0;
        let p = projected_player(&lp(A), &ahead, Sport::Nba, &week(Some(1)));
        assert_eq!(
            p.games.iter().map(Option::is_some).collect::<Vec<_>>(),
            [false, false, true, false, false, false, false]
        );
        assert_eq!(p.avg, 20.0);
    }
}

mod the_matchup {
    use super::*;
    use duel::{duel_days, week_bars, week_summary, Leader};

    fn line(pts: f64, tov: f64) -> StatLine {
        let none = StatLine {
            min: None,
            pts,
            reb: 0.0,
            ast: 0.0,
            stl: 0.0,
            blk: 0.0,
            tov,
            fgm: 5.0,
            fga: 10.0,
            ftm: 0.0,
            fta: 0.0,
            fg3m: 0.0,
            stats: BTreeMap::new(),
        };
        StatLine { min: Some(30.0), ..none }
    }

    /// Monday is final and Tuesday is on. Yours: 1 at G, 2 at UT, 3 on the bench, 4 gone since Monday.
    /// Theirs: 11 at G, 12 at UT today though he sat on Monday, 13 on the bench.
    fn matchup() -> (WeekSource, WeekGrid) {
        let done = |fpts| Some(DayGame { line: Some(line(fpts, 2.0)), ..game(GameStatus::Final, Some(fpts)) });
        let live = |fpts| Some(DayGame { line: Some(line(fpts, 1.0)), ..game(GameStatus::Live, Some(fpts)) });
        let next = || Some(game(GameStatus::Scheduled, None));
        let games = |first: [Option<DayGame>; 3]| first.into_iter().chain([None, None, None, None]).collect::<Vec<_>>();
        let you = vec![
            SourcePlayer { games: games([None, live(20.0), next()]), ..mine(1, 30.0) },
            SourcePlayer { games: games([done(24.5), next(), None]), ..mine(2, 22.0) },
            SourcePlayer { games: games([done(33.5), None, None]), ..mine(3, 18.0) },
        ];
        let opp = vec![
            SourceOpponent { games: games([done(41.0), done(20.0), None]), ..theirs(11, "G", 35.0) },
            SourceOpponent { games: games([done(10.0), live(9.0), next()]), ..theirs(12, "UTIL", 25.0) },
            SourceOpponent { games: games([None, live(31.5), None]), ..theirs(13, "BE", 15.0) },
        ];
        let mut s = source(Some(1), you, opp);
        s.gone.mine = vec![SourcePlayer { games: games([done(12.0), None, None]), ..mine(4, 10.0) }];
        s.past_lineups.opp[0] = Some(vec![(11, UT), (12, BE)]);
        let ahead = || [starts(1), starts(2), sits(3), None];
        let seats = vec![[starts(2), starts(4), sits(3), None], ahead(), ahead(), ahead(), ahead(), ahead(), ahead()];
        let mut g = grid(week(Some(1)), seats);
        g.you[0] = total(Some(36.5), 36.5);
        g.opp[0] = total(Some(41.0), 41.0);
        g.you[1] = total(Some(20.0), 42.0);
        g.opp[1] = total(Some(29.0), 29.0);
        (s, g)
    }

    #[test]
    fn the_opponent_sits_spot_for_spot_and_only_active_spots_count() {
        let (s, g) = matchup();
        let today = &duel_days(&s, &g, &[])[1];
        let pairs = |r: &duel::DuelRow| (r.slot.clone(), r.you.as_ref().map(|f| f.id), r.opp.as_ref().map(|f| f.id));
        assert_eq!(
            today.rows.iter().take(3).map(pairs).collect::<Vec<_>>(),
            [("G".into(), Some(1), Some(11)), ("UT".into(), Some(2), Some(12)), ("BE".into(), Some(3), Some(13))]
        );
        // The bench's points show and never count.
        let bench = today.rows[2].opp.as_ref().unwrap();
        assert_eq!((bench.fpts, bench.counts), (Some(31.5), false));
        assert_eq!((today.opp.live, today.opp.done, today.opp.actual, today.opp.line.pts), (1, 1, Some(29.0), 29.0));
        // Level at G; at UT an expected 22 is ahead of 9 so far.
        assert_eq!((today.rows[0].edge, today.rows[1].edge), (None, Some(Leader::You)));
        assert!(today.rows[1].you.as_ref().unwrap().projected);
    }

    #[test]
    fn a_game_that_is_on_says_what_he_is_heading_for() {
        let (mut s, g) = matchup();
        s.mine[0].games[1].as_mut().unwrap().remaining = 0.25;
        s.opponents[1].games[1].as_mut().unwrap().remaining = 0.5;
        let rows = &duel_days(&s, &g, &[])[1].rows;
        let heading = |f: &Option<duel::Fighter>| f.as_ref().and_then(|f| f.finish_fpts);
        // 20 and a quarter of his 30, against a game that is over; one still to tip, against 9 and half of 25.
        assert_eq!((heading(&rows[0].you), heading(&rows[0].opp)), (Some(27.5), None));
        assert_eq!((heading(&rows[1].you), heading(&rows[1].opp)), (None, Some(21.5)));
    }

    #[test]
    fn a_player_is_priced_for_the_night_he_plays_as_the_grid_prices_him() {
        let (mut s, g) = matchup();
        s.mine[1].day_avg = Some(vec![None, Some(8.5)]);
        let days = duel_days(&s, &g, &[]);
        let ut = &days[1].rows[1];
        assert_eq!((ut.you.as_ref().unwrap().fpts, ut.edge), (Some(8.5), Some(Leader::Opp)));
        // What he scored on Monday is what he scored.
        assert_eq!(days[0].rows[0].you.as_ref().unwrap().fpts, Some(24.5));
    }

    #[test]
    fn whoever_counts_alone_in_a_spot_leads_it_below_zero_too() {
        let (mut s, g) = matchup();
        for fpts in [24.5, 0.0, -1.0, -2.5] {
            s.mine[1].games[0] = Some(game(GameStatus::Final, Some(fpts)));
            let alone = &duel_days(&s, &g, &[])[0].rows[0];
            assert!(alone.opp.is_none());
            assert_eq!(alone.edge, Some(Leader::You), "{fpts}");
        }
    }

    #[test]
    fn a_finished_day_seats_both_sides_as_they_stood() {
        let (s, mut g) = matchup();
        let days = duel_days(&s, &g, &[]);
        let id = |f: &Option<duel::Fighter>| f.as_ref().map(|f| f.id);
        let monday: Vec<_> = days[0].rows.iter().map(|r| (r.group, id(&r.you), id(&r.opp))).collect();
        assert_eq!(
            monday,
            [
                (SeatGroup::Active, Some(2), None),
                (SeatGroup::Active, Some(4), Some(11)),
                (SeatGroup::Bench, Some(3), Some(12)),
                (SeatGroup::Drop, None, None),
            ]
        );
        let as_today = |days: &[duel::DuelDay], i: usize| (days[i].spots_as_today.you, days[i].spots_as_today.opp);
        assert_eq!(
            (as_today(&days, 0), as_today(&days, 1), as_today(&days, 2)),
            ((false, false), (false, false), (false, true))
        );
        // With no record both sides stand in today's spots, and the week says so.
        g.lineups.as_it_stood[0] = false;
        let bare = WeekSource { past_lineups: PerSide { you: vec![None; 7], opp: vec![None; 7] }, ..s };
        let days = duel_days(&bare, &g, &[]);
        assert_eq!(as_today(&days, 0), (true, true));
        assert_eq!(week_summary(&bare, &days).approximate, [0]);
    }

    #[test]
    fn a_preview_marks_its_free_agent_and_puts_the_dropped_player_in_a_row_that_never_counts() {
        let (s, mut g) = matchup();
        let preview = mine(900, 40.0);
        let playing = |mut p: SourcePlayer| {
            p.games[2] = Some(game(GameStatus::Scheduled, None));
            p
        };
        let coming = starts(900).map(|s| Seat { incoming: true, ..s });
        let moved = sits(1).map(|s| Seat { shifted: Some(true), ..s });
        let leaving = starts(2).map(|s| Seat { outgoing: Some(true), ..s });
        g.lineups.seats[2] = vec![coming, None, moved, leaving];
        let days = duel_days(&s, &g, &[playing(preview)]);
        let rows = &days[2].rows;
        let free = rows[0].you.as_ref().unwrap();
        assert_eq!((free.id, free.incoming, free.counts, free.fpts), (900, true, true, Some(40.0)));
        assert!(rows[2].you.as_ref().unwrap().shifted);
        let last = rows.last().unwrap();
        assert_eq!((last.group, last.edge), (SeatGroup::Drop, None));
        assert!(!last.you.as_ref().unwrap().counts);
        // Nothing of it reaches the week so far.
        assert!(week_summary(&s, &days).you.players.iter().all(|p| p.id != 900));
    }

    #[test]
    fn bars_lead_with_the_points_then_the_stats_that_counted() {
        let (mut s, g) = matchup();
        let days = duel_days(&s, &g, &[]);
        let today = &days[1].bars;
        assert_eq!((today[0].key.as_str(), today[0].headline, today[0].you, today[0].opp), ("fpts", true, 20.0, 29.0));
        // Turnovers: the fewer the better.
        let tov = today.iter().find(|b| b.key == "tov").unwrap();
        assert_eq!((tov.you, tov.opp, tov.leader), (1.0, 3.0, Some(Leader::You)));
        assert_eq!(today.iter().find(|b| b.key == "fg_pct").unwrap().you, 0.5);
        // A day ahead has its projection and no box score.
        assert_eq!(days[2].bars.iter().map(|b| (b.key.as_str(), b.projected)).collect::<Vec<_>>(), [("fpts", true)]);

        (s.you.current, s.opp.current) = (Some(58.5), Some(70.0));
        let bars = week_bars(&s, &g, &days);
        assert_eq!((bars[0].you, bars[0].opp), (58.5, 70.0));
        // A category league: ESPN's own standing where it has one, else the box scores.
        s.format = "categories".into();
        s.categories = categories();
        s.week_categories = Some(vec![WeekCategory { key: "pts".into(), you: 300.0, opp: 280.0 }]);
        let bars = week_bars(&s, &g, &days);
        assert_eq!(bars.iter().map(|b| b.key.as_str()).collect::<Vec<_>>(), ["pts", "tov", "fg_pct"]);
        assert_eq!((bars[0].you, bars[0].leader, bars[1].you), (300.0, Some(Leader::You), 5.0));
    }

    #[test]
    fn the_week_so_far_ranks_who_scored_and_keeps_bench_points_apart() {
        let (s, g) = matchup();
        let week = week_summary(&s, &duel_days(&s, &g, &[]));
        let told = |side: &duel::WeekSide| {
            side.players.iter().map(|p| (p.id, p.counted, p.games, p.benched, p.live, p.gone)).collect::<Vec<_>>()
        };
        assert_eq!(
            told(&week.you),
            [
                (2, 24.5, 1, 0.0, false, false),
                (1, 20.0, 1, 0.0, true, false),
                (4, 12.0, 1, 0.0, false, true),
                (3, 0.0, 0, 33.5, false, false)
            ]
        );
        assert_eq!((week.you.counted, week.you.benched), (56.5, 33.5));
        assert_eq!((week.opp.counted, week.opp.benched), (70.0, 41.5));
        assert!(week.started && week.approximate.is_empty());
        let ahead = source(None, vec![], vec![]);
        assert!(!week_summary(&ahead, &[]).started);
    }
}

fn categories() -> Vec<MatchupCategory> {
    let category = |(key, higher_is_better, is_rate): (&str, bool, bool)| MatchupCategory {
        key: key.into(),
        label: key.to_uppercase(),
        higher_is_better,
        is_rate,
        made_of: None,
    };
    [("pts", true, false), ("tov", false, false), ("fg_pct", true, true)].map(category).to_vec()
}

mod the_race {
    use super::*;
    use duel::Leader;
    use race::{race, From, PointKind, Snapshot};

    fn snap(day: usize, you: f64, opp: f64) -> Snapshot {
        Snapshot { day_of_matchup: day, your_score: you, opponent_score: opp, ..Default::default() }
    }

    /// Wednesday is today: Mon and Tue are done, 40 + 35 for you and 30 + 50 for them.
    fn midweek() -> WeekGrid {
        let mut g = grid(week(Some(2)), vec![]);
        let side = |played: [f64; 3], days: [f64; 7]| {
            days.iter().enumerate().map(|(i, &p)| total(played.get(i).copied(), p)).collect::<Vec<_>>()
        };
        g.you = side([40.0, 35.0, 12.0], [40.0, 35.0, 50.0, 45.0, 40.0, 0.0, 30.0]);
        g.opp = side([30.0, 50.0, 20.0], [30.0, 50.0, 44.0, 38.0, 41.0, 20.0, 25.0]);
        g.now = PerSide { you: 87.0, opp: 100.0 };
        g
    }

    #[test]
    fn finished_days_take_espns_word_today_is_live_and_the_rest_is_projected() {
        let history = [snap(0, 0.0, 0.0), snap(1, 41.0, 30.0), snap(2, 75.0, 80.0)];
        let r = race(&source(Some(2), vec![], vec![]), &midweek(), &history, false);
        use {From::Espn, PointKind::*};
        assert_eq!(
            r.points.iter().map(|p| (p.x, p.you, p.opp, p.kind, p.from)).collect::<Vec<_>>(),
            [
                (0.0, 0.0, 0.0, Start, None),
                (1.0, 41.0, 30.0, Final, Some(Espn)),
                (2.0, 75.0, 80.0, Final, Some(Espn)),
                (2.5, 87.0, 100.0, Now, None),
                (3.0, 125.0, 124.0, Projected, None),
                (4.0, 170.0, 162.0, Projected, None),
                (5.0, 210.0, 203.0, Projected, None),
                (6.0, 210.0, 223.0, Projected, None),
                (7.0, 240.0, 248.0, Projected, None),
            ]
        );
        assert_eq!((r.from_espn, r.end.margin), (2, -8.0));
        // A day's own points: the snapshots' difference.
        assert_eq!((r.days[0].you, r.days[0].opp, r.days[0].margin, r.days[0].projected), (41.0, 30.0, 11.0, false));
        assert_eq!((r.days[2].you, r.days[2].opp, r.days[2].margin, r.days[2].projected), (50.0, 44.0, 1.0, true));
        assert_eq!((r.best.you.unwrap().margin, r.best.opp.unwrap().margin), (11.0, -13.0));
        let changes: Vec<_> = r.changes.iter().map(|c| (c.to, c.day, c.projected)).collect();
        assert_eq!(changes, [(Leader::Opp, 1, false), (Leader::You, 2, true), (Leader::Opp, 5, true)]);
        // From 11 ahead to 5 behind: level 11/16 of the way through Tuesday.
        assert!((r.changes[0].x - 1.69).abs() < 0.01);
    }

    #[test]
    fn a_finished_day_without_a_snapshot_falls_back_to_the_weeks_own_total() {
        let r = race(&source(Some(2), vec![], vec![]), &midweek(), &[snap(1, 41.0, 30.0)], false);
        assert_eq!((r.points[2].you, r.points[2].opp, r.points[2].from), (76.0, 80.0, Some(From::Week)));
        assert_eq!(r.from_espn, 1);
    }

    #[test]
    fn a_finished_week_ends_on_its_official_score_whatever_its_days_add_up_to() {
        let mut g = grid(week(None), vec![]);
        g.you = vec![total(Some(50.0), 50.0); 7];
        g.opp = vec![total(Some(49.0), 49.0); 7];
        let mut s = source(None, vec![], vec![]);
        (s.you.current, s.opp.current) = (Some(352.5), Some(360.0));
        let r = race(&s, &g, &[], true);
        assert_eq!((r.end.you, r.end.opp, r.end.margin), (352.5, 360.0, -7.5));
        assert_eq!(r.changes.iter().map(|c| (c.day, c.to)).collect::<Vec<_>>(), [(6, Leader::Opp)]);
        // The days before it, and each day's own points, stay as they were stored.
        assert_eq!((r.points[6].margin, r.days[6].you, r.days[6].opp, r.days[6].margin), (6.0, 50.0, 49.0, -7.5));
        // With no official score on record, the days have the word.
        assert_eq!(race(&source(None, vec![], vec![]), &g, &[], true).end.margin, 7.0);
    }

    #[test]
    fn a_tie_is_not_a_lead() {
        let changes = |margins: [f64; 3]| {
            let mut g = grid(week(None), vec![]);
            g.days.truncate(3);
            let mut before = 0.0;
            g.you = margins.map(|m| total(Some(100.0 + m - std::mem::replace(&mut before, m)), 0.0)).to_vec();
            g.opp = vec![total(Some(100.0), 0.0); 3];
            let r = race(&source(None, vec![], vec![]), &g, &[], true);
            r.changes.iter().map(|c| (c.x, c.day, c.to)).collect::<Vec<_>>()
        };
        assert_eq!(changes([5.0, 0.0, -4.0]), [(2.0, 1, Leader::Opp)]);
        assert!(changes([5.0, 0.0, 6.0]).is_empty());
        assert!(changes([-5.0, -6.0, -7.0]).is_empty());
    }

    fn standing(you: [f64; 3], opp: [f64; 3]) -> Vec<WeekCategory> {
        let all = categories().into_iter().enumerate();
        all.map(|(i, c)| WeekCategory { key: c.key, you: you[i], opp: opp[i] }).collect()
    }

    fn category_source(today: Option<usize>, now: Option<Vec<WeekCategory>>) -> WeekSource {
        let points = source(today, vec![], vec![]);
        WeekSource { format: "categories".into(), categories: categories(), week_categories: now, ..points }
    }

    #[test]
    fn categories_count_the_ones_won_skipping_a_day_without_a_snapshot() {
        let of =
            |v: Vec<WeekCategory>, you: bool| v.into_iter().map(|c| (c.key, if you { c.you } else { c.opp })).collect();
        let monday = standing([100.0, 10.0, 0.5], [90.0, 12.0, 0.52]);
        let history = [Snapshot {
            your_categories: Some(of(monday.clone(), true)),
            opponent_categories: Some(of(monday, false)),
            ..snap(1, 2.0, 1.0)
        }];
        let now = standing([250.0, 30.0, 0.48], [260.0, 30.0, 0.47]);
        let r = race(&category_source(Some(2), Some(now)), &grid(week(Some(2)), vec![]), &history, false);
        let columns: Vec<_> = r.columns.iter().map(|c| (c.day, c.kind, c.won, c.lost, c.tied)).collect();
        assert_eq!(columns, [(0, PointKind::Final, 2, 1, 0), (2, PointKind::Now, 1, 1, 1)]);
        // Fewer turnovers win the category.
        assert_eq!(r.columns[0].cells["tov"].leader, Some(Leader::You));
        assert_eq!(r.points.iter().map(|p| (p.x, p.margin)).collect::<Vec<_>>(), [(0.0, 0.0), (1.0, 1.0), (2.5, 0.0)]);
    }

    #[test]
    fn a_finished_week_is_its_final_comparison_on_its_last_day() {
        let g = grid(week(None), vec![]);
        let last = standing([700.0, 40.0, 0.49], [650.0, 35.0, 0.47]);
        let r = race(&category_source(None, Some(last)), &g, &[], true);
        assert_eq!(r.columns.iter().map(|c| (c.day, c.won, c.lost)).collect::<Vec<_>>(), [(6, 2, 1)]);
        assert_eq!(r.end.margin, 1.0);
        assert!(race(&category_source(None, None), &g, &[], true).columns.is_empty());
    }
}
