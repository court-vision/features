//! The lineup rules, the week and the terminal's commands on a football league: ESPN's football slot
//! ids, and a week that is one lineup day.

use fantasy::desk::autoslot::best_day_staging;
use fantasy::desk::market::FreeAgent;
use fantasy::lineup_rules::{can_occupy, moves, roster_spots, stage, targets, validate, Role};
use fantasy::roster_rules::roster_room;
use fantasy::terminal::plans::{self, PlanAnswer, PlanAsk, PlanOp, PlanRequest, Write};
use fantasy::terminal::read::{self, ReadAnswer, ReadAsk, ReadRequest};
use fantasy::week::board::{slot_rows, LineupPlayer, LineupSlotDef, LineupState, Staged};
use fantasy::week::facts::{
    DailyMatchup, DailyTeam, DayEntry, Facts, Matchup, MatchupPlayer, MatchupTeam, WeeklyMatchup,
};
use fantasy::week::grid::{CellTag, Incoming, SeatGroup, WeekGrid};
use fantasy::week::{answer, WeekAnswer, WeekAsk, WeekRequest};
use sport::Sport;

const QB: i64 = 0;
const RB: i64 = 2;
const WR: i64 = 4;
const TE: i64 = 6;
const OP: i64 = 7;
const DST: i64 = 16;
const K: i64 = 17;
const BE: i64 = 20;
const IR: i64 = 21;
const FLEX: i64 = 23;

/// The Tuesday the week opens on: what its one lineup is filed under.
const TUESDAY: &str = "2026-09-15";

/// ESPN's eligible slots, by position.
fn eligible(position: &str) -> Vec<i64> {
    match position {
        "QB" => vec![0, 7, 20, 21],
        "RB" => vec![2, 3, 23, 7, 20, 21],
        "WR" => vec![3, 4, 5, 23, 7, 20, 21],
        "TE" => vec![5, 6, 23, 7, 20, 21],
        "K" => vec![17, 20, 21],
        "D/ST" => vec![16, 20, 21],
        other => panic!("no position {other}"),
    }
}

fn player(id: i64, position: &str, slot: i64, avg: f64) -> LineupPlayer {
    LineupPlayer {
        player_id: id,
        name: format!("{position} {id}"),
        team: "SF".into(),
        lineup_slot_id: slot,
        eligible_slot_ids: eligible(position),
        has_game_today: true,
        avg_points: avg,
        ..Default::default()
    }
}

/// Every starting spot filled, and on the bench two backs (12 is hurt) and a kicker.
fn roster() -> Vec<LineupPlayer> {
    let hurt = LineupPlayer { injured: true, injury_status: Some("OUT".into()), ..player(12, "RB", BE, 9.0) };
    vec![
        player(1, "QB", QB, 20.0),
        player(2, "RB", RB, 15.0),
        player(3, "RB", RB, 14.0),
        player(4, "WR", WR, 13.0),
        player(5, "WR", WR, 12.0),
        player(6, "TE", TE, 8.0),
        player(7, "WR", FLEX, 11.0),
        player(8, "D/ST", DST, 7.0),
        player(9, "K", K, 6.0),
        player(11, "RB", BE, 10.0),
        hurt,
        player(13, "K", BE, 5.0),
    ]
}

fn board(players: Vec<LineupPlayer>) -> LineupState {
    let slots = [
        (QB, "QB", 1),
        (RB, "RB", 2),
        (WR, "WR", 2),
        (TE, "TE", 1),
        (FLEX, "FLEX", 1),
        (DST, "D/ST", 1),
        (K, "K", 1),
        (BE, "BE", 7),
        (IR, "IR", 1),
    ];
    let def = |&(slot_id, slot, count): &(i64, &str, i64)| LineupSlotDef { slot_id, slot: slot.into(), count };
    LineupState {
        sport: Sport::Nfl,
        nba_date: Some(TUESDAY.into()),
        scoring_period_id: Some(2),
        roster_version: Some("v1".into()),
        can_write: true,
        slots: slots.iter().map(def).collect(),
        slot_counts: slots.iter().map(|&(id, _, count)| (id.to_string(), count)).collect(),
        players,
        ..Default::default()
    }
}

/// A week with one day in it. `day_type`: "today", or "past" once it is over.
fn one_day(day_type: &str, yours: DailyTeam) -> WeeklyMatchup {
    let day = DailyMatchup {
        date: TUESDAY.into(),
        day_type: day_type.into(),
        day_of_week: "Tue".into(),
        your_team: yours,
        ..Default::default()
    };
    WeeklyMatchup { matchup_period: 2, days: vec![day], ended: None }
}

fn this_week(players: Vec<LineupPlayer>) -> Facts {
    Facts {
        sport: Sport::Nfl,
        week: one_day("today", DailyTeam::default()),
        boards: Some(vec![Some(board(players))]),
        today_day: Some(0),
        ..Default::default()
    }
}

fn week(facts: Facts) -> WeekAnswer {
    answer(&WeekRequest { facts, ..Default::default() }).expect("an answer")
}

fn row(grid: &WeekGrid, id: i64) -> (&str, bool, Option<CellTag>, f64) {
    let r = grid.rows.iter().find(|r| r.player_id == Some(id)).expect("a row");
    (&r.slot, r.cells[0].counts, r.cells[0].tag, r.total)
}

fn planned(op: PlanOp) -> Result<(String, String, i64), String> {
    let ask = PlanAsk { team: "Niners".into(), day: None, op, tz: None, today: None };
    let req = PlanRequest { week: this_week(roster()), desk: Default::default(), pool: vec![], ask };
    match plans::answer(&req).expect("an answer") {
        PlanAnswer { plan: Some(plan), write: Some(Write::Lineup { moves, .. }), .. } => {
            Ok((plan.moves[0].from.clone(), plan.moves[0].to.clone(), moves[0].to_slot_id))
        }
        PlanAnswer { error: Some(why), .. } => Err(why),
        other => panic!("{other:?}"),
    }
}

mod the_board {
    use super::*;

    #[test]
    fn its_rows_go_in_its_order_by_its_names() {
        // One in a starting slot the league doesn't have, and one in ESPN's own.
        let strays = [player(14, "QB", OP, 1.0), player(15, "QB", 24, 1.0)];
        let b = board(roster().into_iter().chain(strays).collect());
        let rows = slot_rows(&b, &Staged::new());
        let names: Vec<&str> = rows.iter().map(|r| r.slot.as_str()).collect();
        let starters = ["QB", "RB", "RB", "WR", "WR", "TE", "FLEX", "D/ST", "K"];
        assert_eq!(names[..9], starters);
        assert_eq!(names[9..16], ["BE"; 7]);
        assert_eq!(names[16..], ["IR", "OP", "Slot 24"]);
        let seated: Vec<Option<i64>> = rows[..9].iter().map(|r| r.player).collect();
        assert_eq!(seated, [1, 2, 3, 4, 5, 6, 7, 8, 9].map(Some));
    }

    #[test]
    fn it_says_its_sport_and_one_that_does_not_is_basketballs() {
        let read = |json: &str| serde_json::from_str::<LineupState>(json).unwrap().sport;
        assert_eq!(read(r#"{"sport": "nfl"}"#), Sport::Nfl);
        assert_eq!(read("{}"), Sport::Nba);
    }

    #[test]
    fn ir_holds_no_roster_spot() {
        let b = board(roster());
        assert_eq!((roster_spots(&b), roster_room(&b)), (16, 4));
    }
}

mod moving {
    use super::*;

    #[test]
    fn a_back_can_go_to_flex_and_never_to_quarterback() {
        let b = board(roster());
        // The receiver at FLEX can't take his spot at RB, so a starting back has only the bench.
        assert_eq!(targets(&b, &Staged::new(), 11), [RB, FLEX]);
        assert_eq!(targets(&b, &Staged::new(), 2), [BE]);

        let staged = stage(&b, &Staged::new(), 11, FLEX);
        assert_eq!(staged, Staged::from([(11, FLEX), (7, BE)]));
        assert_eq!(validate(&b, &staged), []);
        let roles: Vec<(i64, Role)> = moves(&b, &staged).iter().map(|m| (m.player_id, m.role(b.sport))).collect();
        assert_eq!(roles, [(11, Role::Start), (7, Role::Bench)]);

        let refused = validate(&b, &Staged::from([(11, QB)]));
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].message, "RB 11 isn't eligible at QB (eligible: RB, RB/WR, FLEX, OP)");
        let crowded = validate(&b, &Staged::from([(11, FLEX)]));
        assert_eq!(crowded[0].message, "FLEX would hold 2 players (limit 1)");
    }

    #[test]
    fn the_bench_is_slot_20() {
        assert_eq!(planned(PlanOp::Bench { p: 7 }), Ok(("FLEX".into(), "BE".into(), BE)));
        assert_eq!(planned(PlanOp::Bench { p: 8 }), Ok(("D/ST".into(), "BE".into(), BE)));
        assert_eq!(planned(PlanOp::Bench { p: 11 }), Err("RB 11 is on the bench already".into()));
        assert_eq!(planned(PlanOp::Start { p: 7 }), Err("WR 7 starts at FLEX already".into()));
    }

    #[test]
    fn ir_takes_only_an_injured_player() {
        let b = board(roster());
        let allowed = |id: i64| can_occupy(&b, b.players.iter().find(|p| p.player_id == id).unwrap(), IR);
        assert!(allowed(12) && !allowed(11));
        assert_eq!(planned(PlanOp::Ir { p: 12 }), Ok(("BE".into(), "IR".into(), IR)));
        let why = planned(PlanOp::Ir { p: 11 }).unwrap_err();
        assert!(why.starts_with("RB 11 can't go on IR"), "{why}");
    }
}

mod the_week {
    use super::*;

    #[test]
    fn a_starter_at_flex_counts_and_a_bench_player_does_not() {
        let got = week(this_week(roster()));
        assert_eq!((got.source.days.len(), got.source.active_slot_count), (1, 9));
        assert_eq!(row(&got.grid, 7), ("FLEX", true, None, 11.0));
        assert_eq!(row(&got.grid, 8), ("D/ST", true, None, 7.0));
        assert_eq!(row(&got.grid, 11), ("BE", false, Some(CellTag::Bench), 0.0));
        // The nine starters and nobody else.
        assert_eq!(got.grid.projected.you, 106.0);
        assert_eq!(got.grid.you[0].starts, 9);
        let groups = |g: SeatGroup| got.grid.lineups.slots.iter().filter(|s| s.group == g).count();
        assert_eq!((groups(SeatGroup::Active), groups(SeatGroup::Bench), groups(SeatGroup::Ir)), (9, 7, 1));
    }

    #[test]
    fn a_finished_week_counts_who_started_by_its_own_record() {
        let entry = |player_id, slot, fpts| DayEntry {
            player_id,
            had_game: Some(true),
            lineup_slot_id: Some(slot),
            fpts: Some(fpts),
            ..Default::default()
        };
        // A cornerback starts in the slot that is basketball's bench.
        let lineup = vec![entry(1, FLEX, 12.0), entry(2, 12, 6.0), entry(3, BE, 30.0), entry(4, IR, 0.0)];
        let team = DailyTeam { roster: lineup, roster_source: Some("snapshot".into()), ..Default::default() };
        // No board was read, so the week itself says the sport.
        let got = week(Facts { sport: Sport::Nfl, week: one_day("past", team), ..Default::default() });
        assert_eq!(got.grid.you[0].actual, Some(18.0));
        assert_eq!(row(&got.grid, 1), ("FLEX", true, None, 12.0));
        assert_eq!(row(&got.grid, 2), ("CB", true, None, 6.0));
        assert_eq!(row(&got.grid, 3), ("BE", false, Some(CellTag::Bench), 0.0));
        assert_eq!(row(&got.grid, 4), ("IR", false, Some(CellTag::Ir), 0.0));
    }

    #[test]
    fn an_answer_names_the_sport_unless_it_is_basketball() {
        let said = |facts| serde_json::to_value(week(facts).source).unwrap().get("sport").cloned();
        assert_eq!(said(this_week(roster())), Some("nfl".into()));
        assert_eq!(said(Facts { week: one_day("today", DailyTeam::default()), ..Default::default() }), None);
    }

    #[test]
    fn its_best_lineup_starts_a_third_back_at_flex() {
        let mut players = roster();
        players.iter_mut().filter(|p| p.player_id == 11).for_each(|p| p.avg_points = 18.0);
        let facts = this_week(players);
        let source = week(facts.clone()).source;
        let b = facts.boards.as_ref().unwrap()[0].as_ref().unwrap();
        let after = |id| best_day_staging(b, &source, 0).get(&id).copied();
        // Three backs and two spots of their own: one of them starts at FLEX, in the receiver's place.
        let backs: Vec<i64> = [2, 3, 11].into_iter().filter(|&id| after(id) == Some(FLEX)).collect();
        assert_eq!((backs.len(), after(7), after(13)), (1, Some(BE), None));
    }

    #[test]
    fn a_free_agent_starts_where_his_position_does() {
        let fa = |id: i64, positions: &[&str]| FreeAgent {
            player_id: id,
            valid_positions: positions.iter().map(|p| p.to_string()).collect(),
            avg_points_season: 16.0,
            game_days: vec![0],
            games_remaining: 1,
            ..Default::default()
        };
        let days = week(this_week(roster())).source.days;
        let starts = |fa: &FreeAgent| fa.on_grid(Sport::Nfl, &days, &[], None).eligible;
        assert_eq!(starts(&fa(90, &["RB"])), [2, 3, 7, 23]);
        assert_eq!(starts(&fa(91, &["D/ST"])), [DST]);
        assert_eq!(starts(&fa(92, &["K"])), [K]);

        // Previewed in the bench kicker's place, each starts where he beats somebody.
        let with = |fa: FreeAgent| {
            let player = fa.on_grid(Sport::Nfl, &days, &[], None);
            let incoming = vec![Incoming { player, replaces: 13, from: None, until: None }];
            let ask = WeekAsk { incoming, ..Default::default() };
            let req = WeekRequest { facts: this_week(roster()), ask, ..Default::default() };
            answer(&req).expect("an answer").grid.projected.you - 106.0
        };
        assert_eq!(with(fa(90, &["RB"])), 5.0, "the receiver at FLEX sits");
        assert_eq!(with(fa(92, &["K"])), 10.0, "the kicker sits");
    }
}

#[test]
fn the_terminal_reads_both_rosters_in_footballs_order() {
    let theirs = |(player_id, slot): (i64, &str)| MatchupPlayer {
        player_id,
        name: format!("O{player_id}"),
        lineup_slot: Some(slot.into()),
        ..Default::default()
    };
    let lineup = [(21, "K"), (22, "BE"), (23, "D/ST"), (24, "FLEX"), (25, "TE"), (26, "QB"), (27, "IR")];
    let opponent_team = MatchupTeam { roster: lineup.map(theirs).to_vec(), ..Default::default() };
    let facts = Facts { live: Some(Matchup { opponent_team, ..Default::default() }), ..this_week(roster()) };
    let rows = |them: bool| {
        let req = ReadRequest { week: facts.clone(), ask: ReadAsk::Roster { them }, ..Default::default() };
        let ReadAnswer::Roster(read) = read::answer(&req).expect("an answer") else { panic!("a roster") };
        read.rows
    };
    let slots: Vec<String> = rows(true).into_iter().map(|r| r.slot).collect();
    assert_eq!(slots, ["QB", "TE", "FLEX", "D/ST", "K", "BE", "IR"]);
    let positions: Vec<Option<String>> = rows(false)[..9].iter().map(|r| r.player.as_ref()?.pos.clone()).collect();
    assert_eq!(positions, ["QB", "RB", "RB", "WR", "WR", "TE", "WR", "D/ST", "K"].map(|p| Some(p.to_string())));
}
