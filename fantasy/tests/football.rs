//! The lineup rules, the week and the terminal's commands on a football league: ESPN's football slot
//! ids, a week that is one lineup day, and box scores in football's own stats.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use fantasy::desk::autoslot::best_day_staging;
use fantasy::desk::duel::{duel_days, week_bars, DuelDay};
use fantasy::desk::market::{FreeAgent, TeamGame};
use fantasy::lineup_rules::{can_occupy, moves, roster_spots, stage, targets, validate, Role};
use fantasy::moves::player_row;
use fantasy::price::Player;
use fantasy::roster_rules::roster_room;
use fantasy::terminal::games::NbaGame;
use fantasy::terminal::plans::{self, PlanAnswer, PlanAsk, PlanOp, PlanRequest, Write};
use fantasy::terminal::read::{self, ReadAnswer, ReadAsk, ReadRequest};
use fantasy::week::board::{slot_rows, LineupPlayer, LineupSlotDef, LineupState, Staged};
use fantasy::week::facts::{
    DailyMatchup, DailyTeam, DayEntry, Facts, LiveStats, Matchup, MatchupPlayer, MatchupTeam, Verdict, WeeklyMatchup,
};
use fantasy::week::grid::{CellState, CellTag, GridCell, Incoming, SeatGroup, Takes, WeekGrid};
use fantasy::week::terminal::TerminalAsk;
use fantasy::week::{answer, WeekAnswer, WeekAsk, WeekRequest};
use sport::Sport;

mod prices;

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
const SUNDAY: &str = "2026-09-20";
/// The Tuesday after, which a two-week round's second lineup is filed under.
const NEXT_TUESDAY: &str = "2026-09-22";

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
    answer(&WeekRequest { facts, ..Default::default() }, None).expect("an answer")
}

fn row(grid: &WeekGrid, id: i64) -> (&str, bool, Option<CellTag>, f64) {
    let r = grid.rows.iter().find(|r| r.player_id == Some(id)).expect("a row");
    (&r.slot, r.cells[0].counts, r.cells[0].tag, r.total)
}

fn cell(got: &WeekAnswer, id: i64) -> &GridCell {
    &got.grid.rows.iter().find(|r| r.player_id == Some(id)).expect("a row").cells[0]
}

fn stats(of: &[(&str, f64)]) -> BTreeMap<String, f64> {
    of.iter().map(|&(key, n)| (key.to_string(), n)).collect()
}

/// A finished week's entry: his slot, his points when he played and his box score.
fn played(player_id: i64, slot: i64, fpts: Option<f64>, line: &[(&str, f64)]) -> DayEntry {
    DayEntry {
        player_id,
        had_game: Some(true),
        lineup_slot_id: Some(slot),
        fpts,
        stats: stats(line),
        game_date: Some(SUNDAY.into()),
        ..Default::default()
    }
}

/// The matchup's one day, and its bars by key: (yours, theirs).
fn duel(got: &WeekAnswer) -> (DuelDay, HashMap<String, (f64, f64)>) {
    let mut days = duel_days(&got.source, &got.grid, &[]);
    let bars = week_bars(&got.source, &got.grid, &days).into_iter().map(|b| (b.key, (b.you, b.opp))).collect();
    (days.remove(0), bars)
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
    fn a_player_without_a_box_score_can_say_so_with_a_null() {
        let entry: DayEntry = serde_json::from_value(serde_json::json!({"player_id": 1, "stats": null})).unwrap();
        let live: LiveStats = serde_json::from_value(serde_json::json!({"game_status": 2, "stats": null})).unwrap();
        assert!(entry.stats.is_empty() && live.stats.is_empty());
    }

    #[test]
    fn a_finished_weeks_box_scores_are_footballs() {
        let on_record = |roster| DailyTeam { roster, roster_source: Some("snapshot".into()), ..Default::default() };
        let yours = vec![
            played(1, QB, Some(24.3), &[("pass_yds", 301.0), ("pass_td", 2.0), ("pass_int", 1.0)]),
            played(2, RB, Some(18.1), &[("rush_yds", 91.0), ("rush_td", 1.0), ("rec", 3.0)]),
            played(3, FLEX, Some(9.0), &[("rush_yds", 40.0), ("rec", 5.0)]),
            played(4, BE, Some(30.0), &[("rush_yds", 180.0), ("rush_td", 2.0)]),
            // In uniform and never on the field, and one whose points nobody has worked out yet.
            played(5, WR, None, &[]),
            played(6, TE, None, &[("rec", 2.0)]),
        ];
        let theirs = vec![played(21, RB, Some(7.0), &[("rush_yds", 70.0)])];
        let mut facts = Facts { sport: Sport::Nfl, week: one_day("past", on_record(yours)), ..Default::default() };
        facts.week.days[0].opponent_team = on_record(theirs);
        let got = week(facts);

        let passer = cell(&got, 1);
        assert_eq!((passer.state, passer.value, passer.counts), (CellState::Final, Some(24.3), true));
        assert_eq!(passer.date.as_deref(), Some(SUNDAY));
        let line = passer.line.as_ref().expect("a line");
        assert_eq!(line.stats, stats(&[("pass_yds", 301.0), ("pass_td", 2.0), ("pass_int", 1.0)]));
        assert_eq!((line.pts, line.min), (0.0, None));
        assert_eq!((cell(&got, 5).state, &cell(&got, 5).line), (CellState::Dnp, &None));
        assert_eq!((cell(&got, 6).state, cell(&got, 6).value), (CellState::Final, None));

        // The starters' points, and the starters' stats: the back on the bench ran for nobody.
        assert_eq!((got.grid.you[0].actual, got.grid.opp[0].actual), (Some(51.4), Some(7.0)));
        let (day, bars) = duel(&got);
        let sum = [("pass_int", 1.0), ("pass_td", 2.0), ("pass_yds", 301.0)];
        assert_eq!(
            day.you.line.stats,
            stats(&[&sum[..], &[("rec", 10.0), ("rush_td", 1.0), ("rush_yds", 131.0)]].concat())
        );
        assert_eq!((bars["rush_yds"], bars["pass_yds"]), ((131.0, 70.0), (301.0, 0.0)));
        // A stat neither side has is left out, and so are basketball's.
        assert!(!bars.contains_key("fum_lost") && !bars.contains_key("pts") && !bars.contains_key("fg_pct"));
        let thrown = day.bars.iter().find(|b| b.key == "pass_int").expect("a bar");
        assert!(thrown.lower_is_better && thrown.label == "INT");
    }

    #[test]
    fn a_week_under_way_has_games_over_on_and_to_come() {
        let mut players = roster();
        let sunday = |p: &mut LineupPlayer| {
            p.opponent = Some("@ DAL".into());
            p.game_time_et = Some("13:00".into());
            p.game_date = Some(SUNDAY.into());
        };
        players.iter_mut().filter(|p| [4, 5].contains(&p.player_id)).for_each(sunday);
        let scored = |player_id, live| MatchupPlayer { player_id, live: Some(live), ..Default::default() };
        // The back played on Thursday, and it is Sunday afternoon: the receiver's game is in its third quarter.
        let over = LiveStats {
            live_fpts: 18.1,
            stats: stats(&[("rush_yds", 91.0), ("rush_td", 1.0)]),
            game_status: 3,
            ..Default::default()
        };
        let on = LiveStats {
            live_fpts: 7.5,
            stats: stats(&[("rec", 4.0), ("rec_yds", 35.0)]),
            game_status: 2,
            period: Some(3),
            game_clock: Some("3:00".into()),
            ..Default::default()
        };
        let your_team = MatchupTeam { roster: vec![scored(2, over), scored(4, on)], ..Default::default() };
        let live = Matchup { your_team, game_date: Some(SUNDAY.into()), ..Default::default() };
        let facts = Facts { live: Some(live), ..this_week(players) };
        let terminal = Some(TerminalAsk { team_name: "Niners".into(), ..Default::default() });
        let got = answer(&WeekRequest { facts, terminal, ..Default::default() }, None).expect("an answer");

        let (back, receiver, waiting) = (cell(&got, 2), cell(&got, 4), cell(&got, 5));
        assert_eq!((back.state, back.value), (CellState::Final, Some(18.1)));
        assert_eq!(back.line.as_ref().unwrap().stats["rush_yds"], 91.0);
        // His game said no date of its own, so the lineup's stands for it.
        assert_eq!(back.date.as_deref(), Some(TUESDAY));
        assert_eq!((receiver.state, receiver.note.as_deref()), (CellState::Live, Some("Q3 3:00")));
        assert_eq!(receiver.line.as_ref().unwrap().stats, stats(&[("rec", 4.0), ("rec_yds", 35.0)]));
        assert_eq!((waiting.state, waiting.value), (CellState::Upcoming, Some(12.0)));
        assert_eq!((waiting.date.as_deref(), waiting.note.as_deref()), (Some(SUNDAY), Some("13:00")));

        // 18 of the receiver's 60 minutes are left, so 0.3 of his 13.
        assert_eq!(got.grid.you[0].actual, Some(25.6));
        assert_eq!(got.grid.projected.you, 106.0 - 15.0 + 18.1 - 13.0 + 7.5 + 3.9);

        let seats = &got.terminal.as_ref().expect("the terminal's week").days[0].lineup;
        let word = |i: usize| seats[i].game.as_ref().expect("a game").text.as_str();
        assert_eq!((word(3), word(4)), ("@DAL Q3 3:00", "@DAL Sun 1:00P"));
    }

    #[test]
    fn a_ruling_on_sundays_game_is_the_weeks() {
        let ruled = |game_date: &str| {
            let mut players = roster();
            for p in &mut players {
                p.nba_player_id = Some(p.player_id);
                p.game_date = Some(SUNDAY.into());
            }
            let out =
                Verdict { nba_player_id: 4, game_date: game_date.into(), verdict: "out".into(), ..Default::default() };
            let got = week(Facts { verdicts: vec![out], ..this_week(players) });
            (cell(&got, 4).state, got.source.mine.iter().find(|p| p.id == 4).unwrap().injury.clone())
        };
        let out = (CellState::Out, Some("OUT".to_string()));
        assert_eq!((ruled(SUNDAY), ruled(TUESDAY)), (out.clone(), out));
        assert_eq!(ruled(NEXT_TUESDAY), (CellState::Upcoming, None));
    }

    #[test]
    fn a_free_agents_game_is_the_one_his_team_plays_that_week() {
        let days = week(this_week(roster())).source.days;
        let game = |date: &str, opponent: &str, status: &str| TeamGame {
            date: date.into(),
            home: false,
            opponent: opponent.into(),
            status: status.into(),
        };
        let fa = FreeAgent { player_id: 90, game_days: vec![0], ..Default::default() };
        let on = |schedule: &[TeamGame]| fa.on_grid(Sport::Nfl, &days, schedule, None).games[0].clone();
        let next = game("2026-09-27", "SEA", "scheduled");
        let got = on(&[game("2026-09-20T17:00:00Z", "DAL", "scheduled"), next.clone()]).expect("a game");
        assert_eq!((got.opp.as_deref(), got.date.as_deref()), (Some("@ DAL"), Some(SUNDAY)));
        assert_eq!(on(&[game("2026-09-17", "DAL", "final"), next]), None, "played on Thursday already");
    }

    #[test]
    fn with_no_board_and_no_record_its_lineup_is_footballs_usual_one() {
        let got = week(Facts { sport: Sport::Nfl, week: one_day("today", DailyTeam::default()), ..Default::default() });
        assert_eq!(got.source.active_slot_count, 9);
        let names: Vec<&str> = got.grid.lineups.slots.iter().map(|s| s.slot.as_str()).collect();
        assert_eq!(names[..9], ["QB", "RB", "RB", "WR", "WR", "TE", "FLEX", "D/ST", "K"]);
        assert_eq!((&names[9..16], &names[16..]), (&["BE"; 7][..], &["IR"][..]));
    }

    #[test]
    fn an_answer_says_nothing_of_what_only_football_has() {
        let entry = DayEntry {
            player_id: 1,
            had_game: Some(true),
            lineup_slot_id: Some(11),
            fpts: Some(41.0),
            pts: Some(30.0),
            ..Default::default()
        };
        let team = DailyTeam { roster: vec![entry], roster_source: Some("snapshot".into()), ..Default::default() };
        let got = serde_json::to_value(week(Facts { week: one_day("past", team), ..Default::default() })).unwrap();
        let game = &got["source"]["mine"][0]["games"][0];
        assert_eq!((&game["line"]["pts"], &game["fpts"]), (&30.0.into(), &41.0.into()));
        assert!(game.get("date").is_none() && game["line"].get("stats").is_none(), "{game}");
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
        let after = |id| best_day_staging(b, &source, 0, &HashSet::new()).get(&id).copied();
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
            let incoming = vec![Incoming { player, replaces: 13, from: None, until: None, takes: Takes::Best }];
            let ask = WeekAsk { incoming, ..Default::default() };
            let req = WeekRequest { facts: this_week(roster()), ask, ..Default::default() };
            answer(&req, None).expect("an answer").grid.projected.you - 106.0
        };
        assert_eq!(with(fa(90, &["RB"])), 5.0, "the receiver at FLEX sits");
        assert_eq!(with(fa(92, &["K"])), 10.0, "the kicker sits");
    }
}

/// A two-week playoff round: two lineups, seven days apart.
mod two_weeks {
    use super::*;
    use fantasy::matchup::{self, MatchupRequest};
    use fantasy::stream::{self, StreamRequest};
    use prices::{FixturePlayer, FixtureSource};
    use serde_json::{json, Value};

    /// The first week's board is read, the second's isn't.
    fn round() -> Facts {
        let mut facts = this_week(roster());
        facts.week.days.push(DailyMatchup {
            date: NEXT_TUESDAY.into(),
            day_type: "future".into(),
            day_index: 1,
            day_of_week: "Tue".into(),
            ..Default::default()
        });
        facts.boards = Some(vec![Some(board(roster())), None]);
        facts
    }

    /// San Francisco plays both weeks, and one back is worth 12 a week at nine chances in ten.
    fn engine() -> FixtureSource {
        let weeks = [TUESDAY, NEXT_TUESDAY].map(|d| d.parse().unwrap());
        let back =
            FixturePlayer { team: "SF".into(), value: 12.0, chance: weeks.iter().map(|&day| (day, 0.9)).collect() };
        FixtureSource {
            known_from: weeks[0],
            nights: BTreeMap::from([("SF".into(), weeks.to_vec())]),
            players: HashMap::from([(90, back)]),
        }
    }

    #[test]
    fn a_pickup_for_the_second_week_is_for_the_next_scoring_period() {
        let back = FreeAgent {
            player_id: 90,
            name: "RB 90".into(),
            valid_positions: vec!["RB".into()],
            avg_points_season: 16.0,
            game_days: vec![0, 1],
            games_remaining: 2,
            ..Default::default()
        };
        let op = PlanOp::Add { fa: 90, drop: Some(13), bench: false, claim: None };
        let ask = PlanAsk { team: "Niners".into(), day: Some(1), op, tz: None, today: None };
        let req = PlanRequest { week: round(), desk: Default::default(), pool: vec![back], ask };
        let got = plans::answer(&req).expect("an answer");
        // The board's own period is 2.
        assert_eq!(
            got.write,
            Some(Write::Schedule {
                add: 90,
                drop: Some(13),
                day: 1,
                scoring_period_id: 3,
                start_over_idle: true,
                claim_on_waivers: false
            }),
            "{got:?}"
        );
    }

    #[test]
    fn a_kickoff_locks_the_players_in_it_and_not_the_week() {
        // The back starting at RB 2 played on Thursday; a back on the wire plays on Sunday.
        let mut players = roster();
        players[1].game_started = true;
        let wire = FreeAgent {
            player_id: 90,
            name: "RB 90".into(),
            team: "DAL".into(),
            avg_points_season: 12.0,
            valid_positions: vec!["RB".into(), "FLEX".into()],
            game_days: vec![0],
            games_remaining: 1,
            ..Default::default()
        };
        let adding = |drop: i64| {
            let op = PlanOp::Add { fa: 90, drop: Some(drop), bench: false, claim: None };
            let ask = PlanAsk { team: "Niners".into(), day: None, op, tz: None, today: None };
            let req = PlanRequest {
                week: this_week(players.clone()),
                desk: Default::default(),
                pool: vec![wire.clone()],
                ask,
            };
            plans::answer(&req).expect("an answer")
        };
        let got = adding(13);
        let plan = got.plan.expect("a plan");
        assert_eq!((plan.games, plan.leaves, plan.scheduled), (Some(1), None, false), "{:?}", got.error);
        assert!(matches!(got.write, Some(Write::Transact { add: Some(90), drop: Some(13), .. })));
    }

    #[test]
    fn a_game_later_in_the_week_under_way_is_still_priced() {
        let req: StreamRequest = serde_json::from_value(json!({
            "mode": "week", "start": TUESDAY, "today": SUNDAY, "on_day": SUNDAY, "sport": "nfl", "weights": {},
            "players": [{"espn_id": 90, "nba_id": 90, "name": "RB 90", "game_days": [0, 1]}],
        }))
        .unwrap();
        let got = stream::answer(&req, Some(&engine())).expect("an answer");
        assert_eq!(serde_json::to_value(&got.players[0]).unwrap()["live_values"], json!([10.8, 10.8]));
    }

    #[test]
    fn a_position_is_paid_its_own_in_football_alone() {
        let ask = |sport: &str| -> StreamRequest {
            serde_json::from_value(json!({
                "mode": "week", "start": TUESDAY, "today": TUESDAY, "on_day": TUESDAY, "sport": sport, "weights": {},
                "position_weights": {"D/ST": {"def_sack": 1.0}}, "players": [],
            }))
            .unwrap()
        };
        assert!(stream::answer(&ask("nfl"), None).is_ok());
        let refused = stream::answer(&ask("nba"), None).unwrap_err();
        assert!(refused.message.starts_with("basketball pays every position alike"), "{}", refused.message);
    }

    #[test]
    fn a_free_agents_second_game_is_a_week_after_his_first() {
        let list = |on_day: &str| -> Value {
            let req: StreamRequest = serde_json::from_value(json!({
                "mode": "week", "start": TUESDAY, "today": TUESDAY, "on_day": on_day, "sport": "nfl", "weights": {},
                "players": [{"espn_id": 90, "nba_id": 90, "name": "RB 90", "game_days": [0, 1]}],
            }))
            .unwrap();
            let got = stream::answer(&req, Some(&engine())).expect("an answer");
            serde_json::to_value(&got.players[0]).unwrap()
        };
        let got = list(NEXT_TUESDAY);
        assert_eq!((&got["live_values"], &got["live_day"]), (&json!([10.8, 10.8]), &json!(10.8)));
        assert_eq!(got["score"], json!(21.6));
    }

    #[test]
    fn the_what_if_counts_weeks() {
        let side = json!([{"player_id": 90, "name": "RB 90", "value": 5.0, "game_days": [1]}]);
        let mut req: MatchupRequest = serde_json::from_value(json!({
            "start": TUESDAY, "today": NEXT_TUESDAY, "last_day": 1, "sport": "nfl", "weights": {},
            "current": [100.0, 90.0], "you": side, "opponent": [],
        }))
        .unwrap();
        let finish = |req: &MatchupRequest| matchup::answer(req, Some(&engine())).map(|a| a.you.before);
        assert_eq!(finish(&req).unwrap(), 110.8);
        // His first game is behind him: today is the round's second day.
        req.you[0].game_days = vec![0, 1];
        assert!(finish(&req).unwrap_err().message.contains("game days are today (1) to"));
    }
}

#[test]
fn a_trade_names_footballs_positions() {
    let listed = |slots: &[&str]| {
        let player = Player {
            name: "WR 4".into(),
            espn_id: Some(4),
            player_id: Some(4),
            team: Some("SF".into()),
            slots: slots.iter().map(|s| s.to_string()).collect::<BTreeSet<String>>(),
            by_kind: Vec::new(),
            slot: None,
            projected: true,
            unplayed: false,
            nights: BTreeMap::new(),
            per_game: 13.0,
        };
        player_row(Sport::Nfl, &player, &HashMap::new()).positions
    };
    assert_eq!(listed(&["RB", "RB/WR", "FLEX", "OP", "BE", "IR"]), ["RB"]);
    assert_eq!(listed(&["D/ST", "BE", "IR"]), ["D/ST"]);
    // Listed at two: a receiver who lines up in the backfield.
    assert_eq!(listed(&["WR", "RB", "RB/WR", "WR/TE", "FLEX", "OP", "BE"]), ["RB", "WR"]);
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
        let ReadAnswer::Roster(read) = read::answer(&req, None).expect("an answer") else { panic!("a roster") };
        read.rows
    };
    let slots: Vec<String> = rows(true).into_iter().map(|r| r.slot).collect();
    assert_eq!(slots, ["QB", "TE", "FLEX", "D/ST", "K", "BE", "IR"]);
    let positions: Vec<Option<String>> = rows(false)[..9].iter().map(|r| r.player.as_ref()?.pos.clone()).collect();
    assert_eq!(positions, ["QB", "RB", "RB", "WR", "WR", "TE", "WR", "D/ST", "K"].map(|p| Some(p.to_string())));
}

#[test]
fn a_weeks_games_say_the_day_each_is_on() {
    let game = |home: &str, date: Option<&str>| NbaGame {
        home_team: home.into(),
        away_team: "DAL".into(),
        status: "scheduled".into(),
        start_time_et: Some("13:00".into()),
        game_date: date.map(str::to_string),
        ..Default::default()
    };
    let read = |date: &str, games: Vec<NbaGame>| {
        let ask = ReadAsk::Games { date: date.into() };
        let req = ReadRequest { week: this_week(roster()), ask, games, ..Default::default() };
        let ReadAnswer::Games(night) = read::answer(&req, None).expect("an answer") else { panic!("games") };
        let day = night.day.map(|d| d.index);
        (day, night.games.iter().map(|g| (g.when.clone(), g.you.len())).collect::<Vec<_>>())
    };
    // The week as one night, by its Tuesday.
    let week = read(TUESDAY, vec![game("SF", Some(SUNDAY)), game("SEA", None)]);
    assert_eq!(week, (Some(0), vec![("Sun 1:00P".into(), 12), ("1:00P".into(), 0)]));
    // Sunday alone is in the same lineup.
    assert_eq!(read(SUNDAY, vec![game("SF", Some(SUNDAY))]), (Some(0), vec![("1:00P".into(), 12)]));
    assert_eq!(read(NEXT_TUESDAY, vec![game("SF", None)]), (None, vec![("1:00P".into(), 0)]));
}

#[test]
fn nobody_whose_game_has_begun_is_given_up_for_a_free_agent() {
    use fantasy::desk::choices::AddPick;
    use fantasy::desk::pool::{self, PoolAsk, PoolRequest};
    // Sunday evening: the kicker and the defense, the two that score least, have played.
    let mut players = roster();
    players.iter_mut().filter(|p| [8, 9].contains(&p.player_id)).for_each(|p| {
        (p.game_date, p.game_started, p.locked) = (Some(SUNDAY.into()), true, true);
    });
    let back = FreeAgent {
        player_id: 90,
        valid_positions: vec!["RB".into()],
        game_days: vec![0],
        live_values: Some(vec![16.0]),
        ..Default::default()
    };
    let ask = PoolAsk::Drops { player: 90, day: None, from: None };
    let mut req = PoolRequest { week: this_week(players), pool: vec![back], ask, ..Default::default() };
    let answer = pool::answer(&req, None).expect("an answer");
    let offered: Vec<i64> = answer.drops.iter().filter_map(|gain| gain.drop).collect();
    assert!(!offered.is_empty() && !offered.contains(&8) && !offered.contains(&9), "{offered:?}");

    // Nor does it gain anything where he is named: by the list of who could replace him, or by a pickup staged
    // before his game began.
    let week = |answer: &pool::PoolAnswer| answer.rows[0].best.as_ref().map(|gain| gain.week);
    for (player, stays) in [(8, true), (9, true), (offered[0], false)] {
        req.ask = PoolAsk::Replace { player, from: None };
        let gain = week(&pool::answer(&req, None).expect("an answer")).expect("a gain");
        assert_eq!(gain == 0.0, stays, "{player}: {gain}");
    }
    req.ask = PoolAsk::Drops { player: 90, day: None, from: None };
    req.choices.add = Some(AddPick { player: 90, drop: Some(8), ..AddPick::default() });
    let drops = pool::answer(&req, None).expect("an answer").drops;
    let staged = drops.iter().find(|gain| gain.drop == Some(8)).expect("the one picked");
    assert_eq!(staged.week, 0.0);
}
