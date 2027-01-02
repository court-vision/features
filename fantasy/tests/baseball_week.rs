//! A baseball league's week on the desk: one who hits and pitches has the line of the slot he is in, and a day's
//! rates are worked out from its counts.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use fantasy::desk::duel::{Fighter, Leader, StatBar};
use fantasy::desk::view::{view, DeskRequest, DeskView, MatchupView};
use fantasy::price::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
use fantasy::week::grid::CellState;
use fantasy::week::source::{PerSide, StatLine};
use serde_json::{json, Value};

/// He hits and pitches; the others are a shortstop, and the opponent's hitter and pitcher.
const BOTH: i64 = 1;
const SHORTSTOP: i64 = 2;
const THEIR_BAT: i64 = 3;
const THEIR_ARM: i64 = 4;

const SS: i64 = 4;
const UTIL: i64 = 12;
const P: i64 = 13;
const BE: i64 = 16;

const HITTER: usize = 0;
const PITCHER: usize = 1;
const TODAY: usize = 1;

type Of = BTreeMap<&'static str, f64>;

/// Each player's line by the kind of slot he is in, and the chance of it.
struct Model(HashMap<(i64, usize), (Of, f64)>);

impl Source for Model {
    fn known_from(&self) -> NaiveDate {
        NaiveDate::default()
    }
    fn team_nights(&self, _team: &str) -> &[NaiveDate] {
        &[]
    }
    fn teams(&self) -> Vec<&str> {
        Vec::new()
    }
    fn stats(&self) -> Vec<&'static str> {
        vec!["ab", "h", "hr", "outs", "er", "k"]
    }
    fn pricer(&self, _scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Worth(self))
    }
    fn line_on(&self, player_id: i64, _day: NaiveDate, kind: usize) -> Option<NightLine> {
        let (line, chance) = self.0.get(&(player_id, kind))?;
        Some(NightLine { line: line.clone().into_iter().collect(), chance: *chance })
    }
    fn knows(&self, player_id: i64, _day: NaiveDate) -> bool {
        (BOTH..=THEIR_ARM).contains(&player_id)
    }
}

struct Worth<'a>(&'a Model);

impl Pricer for Worth<'_> {
    /// The same every day: a point for a hit, four more when it is a home run; for an out, a strikeout and an earned
    /// run what ESPN's own scoring gives.
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        const POINTS: [(&str, f64); 5] = [("h", 1.0), ("hr", 4.0), ("outs", 1.0), ("k", 1.0), ("er", -2.0)];
        let value = |line: &Of| POINTS.iter().map(|(stat, points)| points * line.get(stat).unwrap_or(&0.0)).sum();
        let nights = [HITTER, PITCHER].into_iter().fold(ByKind::default(), |all, kind| {
            let his = self.0 .0.get(&(player_id, kind));
            his.map_or(all, |(line, chance)| all.and(kind, Night { value: value(line), chance: *chance }))
        });
        Some(Projected { team: None, on: Box::new(move |_| nights), per_game: 0.0 })
    }
}

fn model() -> Model {
    let bat = |ab: f64, h: f64, hr: f64| Of::from([("ab", ab), ("h", h), ("hr", hr)]);
    let arm = |outs: f64, er: f64, k: f64| Of::from([("outs", outs), ("er", er), ("k", k)]);
    Model(HashMap::from([
        ((BOTH, HITTER), (bat(4.0, 1.2, 0.3), 1.0)),
        ((BOTH, PITCHER), (arm(18.0, 2.0, 7.0), 1.0)),
        ((SHORTSTOP, HITTER), (bat(4.0, 1.0, 0.1), 0.5)),
        ((THEIR_BAT, HITTER), (bat(4.0, 1.0, 0.2), 1.0)),
        ((THEIR_ARM, PITCHER), (arm(15.0, 3.0, 5.0), 1.0)),
    ]))
}

const SCORED: [(&str, bool, bool); 5] =
    [("hr", true, false), ("avg", true, true), ("sb", true, false), ("k", true, false), ("era", false, true)];

fn totals(of: Value) -> Value {
    json!({"totals": of, "raw": {"h": 8.0, "ab": 30.0, "er": 0.0, "outs": 0.0}, "wins": 0, "losses": 0, "ties": 0})
}

/// Monday 7 June to Wednesday, today Tuesday: games in the evening today, and again tomorrow. On Monday yours hit and
/// nobody of theirs pitched. He who does both is in `slot`.
fn request(slot: i64) -> Value {
    let team = |id: i64| if id <= SHORTSTOP { "LAD" } else { "NYY" };
    let position = |id: i64| ["DH", "SS", "SS", "SP"][id as usize - 1];
    let slot_of = |id: i64| [slot, SS, SS, P][id as usize - 1];
    let entry = |id: i64, day: usize| {
        let mut e = json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "team": team(id),
                           "position": position(id), "lineup_slot_id": slot_of(id)});
        let more = match (day, id) {
            (0, SHORTSTOP) => json!({"had_game": true, "fpts": 5.0, "stats": {"ab": 4.0, "h": 2.0, "hr": 1.0}}),
            (0, THEIR_BAT) => json!({"had_game": true, "fpts": 1.0, "stats": {"ab": 3.0, "h": 1.0}}),
            (0, _) => json!({"had_game": false}),
            _ => json!({"has_game": true, "opponent": "vs BOS", "game_time_et": "19:10"}),
        };
        e.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e
    };
    let day = |i: usize| {
        let kind = ["past", "today", "future"][i];
        json!({"date": format!("2027-06-0{}", 7 + i), "day_type": kind, "day_of_week": "Day", "day_index": i,
               "your_team": {"roster": [entry(BOTH, i), entry(SHORTSTOP, i)], "roster_source": "snapshot"},
               "opponent_team": {"roster": [entry(THEIR_BAT, i), entry(THEIR_ARM, i)], "roster_source": "snapshot"}})
    };
    let board = |i: usize| {
        let player = |id: i64, eligible: &[i64]| {
            json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "team": team(id),
                   "position": position(id), "lineup_slot_id": slot_of(id), "eligible_slot_ids": eligible,
                   "has_game_today": i > 0})
        };
        let spots = [(SS, "SS"), (UTIL, "UTIL"), (P, "P"), (BE, "BE")];
        let spots = spots.map(|(id, name)| json!({"slot_id": id, "slot": name, "count": 1}));
        json!({"sport": "mlb", "nba_date": format!("2027-06-0{}", 7 + i), "scoring_period_id": 75 + i, "can_write": true,
               "slots": spots, "players": [player(BOTH, &[UTIL, P, BE]), player(SHORTSTOP, &[SS, UTIL, BE])]})
    };
    let side = |ids: [i64; 2], categories: Value| {
        let name = |id: i64| ["UTIL", "SS", "SS", "P"][id as usize - 1];
        let roster = ids.map(|id| {
            json!({"player_id": id, "nba_player_id": id, "name": format!("Player {id}"), "team": team(id),
                   "position": position(id), "lineup_slot": name(id), "avg_points": 3.0, "opponent": "vs BOS",
                   "game_time_et": "19:10"})
        });
        json!({"team_name": "Team", "current_score": 1.0, "roster": roster, "categories": categories})
    };
    let item = |(key, higher, rate): (&str, bool, bool)| {
        json!({"key": key, "label": key.to_uppercase(), "you": 0.0, "opp": if key == "era" { 4.5 } else { 0.0 },
               "higher_is_better": higher, "is_rate": rate})
    };
    json!({
        "week": {
            "week": {"sport": "mlb", "matchup_period": 9, "days": [day(0), day(1), day(2)]},
            "live": {
                "sport": "mlb",
                "your_team": side([BOTH, SHORTSTOP], totals(json!({"hr": 1.0, "avg": 0.267, "sb": 0.0, "k": 0.0}))),
                "opponent_team": side([THEIR_BAT, THEIR_ARM],
                                      totals(json!({"hr": 0.0, "avg": 0.267, "sb": 0.0, "k": 0.0, "era": 4.5}))),
                "scoring_format": "categories",
                "category_comparison": {"items": SCORED.map(item)}
            },
            "boards": [board(0), board(1), board(2)],
            "today_day": TODAY
        },
        "look": {"matchup": true},
        "desk": {"categories": [
            {"key": "hr"}, {"key": "avg", "numerator": "h", "denominator": "ab"}, {"key": "sb"}, {"key": "k"},
            {"key": "era", "higher_is_better": false, "numerator": "er", "denominator": "outs", "per": 27.0}]}
    })
}

fn drawn(req: &Value) -> DeskView {
    drawn_by(&model(), req)
}

fn drawn_by(model: &Model, req: &Value) -> DeskView {
    let req: DeskRequest = serde_json::from_value(req.clone()).expect("a request");
    view(&req, Some(model)).expect("a desk")
}

/// The same week when neither pitcher's turn comes.
fn nobody_pitches() -> Model {
    let mut model = model();
    model.0.retain(|(_, kind), _| *kind == HITTER);
    model
}

/// What the week is projected to end at in a category: yours, theirs.
fn ends(desk: &DeskView, key: &str) -> (f64, f64) {
    let finish = matchup(desk).finish.as_ref().expect("the week's end");
    finish.categories.iter().find(|c| c.key == key).map(|c| (c.you, c.opp)).expect("the category")
}

fn matchup(desk: &DeskView) -> &MatchupView {
    desk.matchup.as_ref().expect("the matchup beside it")
}

fn stats(line: &StatLine) -> Vec<(&str, f64)> {
    line.stats.iter().map(|(key, x)| (key.as_str(), *x)).collect()
}

/// What his cell expects of him on a day, and what the matchup beside it does.
fn expected(desk: &DeskView, day: usize) -> (StatLine, StatLine) {
    let seat = desk.grid.lineups.seats[day].iter().flatten().find(|s| s.player_id == BOTH).expect("his seat");
    let fighters = matchup(desk).days[day].rows.iter().filter_map(|r| r.you.as_ref());
    let game = fighters.filter(|f| f.id == BOTH).find_map(|f| f.game.clone()).expect("his game");
    (seat.cell.expected.clone().expect("a line"), game.expected.expect("a line"))
}

fn bar<'a>(bars: &'a [StatBar], key: &str) -> &'a StatBar {
    bars.iter().find(|b| b.key == key).unwrap_or_else(|| panic!("no bar for {key}"))
}

#[test]
fn one_who_hits_and_pitches_has_the_line_of_his_slot() {
    let bat = vec![("ab", 4.0), ("h", 1.2), ("hr", 0.3)];
    let arm = vec![("er", 2.0), ("k", 7.0), ("outs", 18.0)];
    // On the bench: that of what he is worth the most as.
    for (slot, own) in [(UTIL, &bat), (P, &arm), (BE, &arm)] {
        let desk = drawn(&request(slot));
        for day in [TODAY, 2] {
            let (cell, beside) = expected(&desk, day);
            assert_eq!((&stats(&cell), &stats(&beside)), (own, own), "slot {slot}, day {day}");
        }
    }
}

#[test]
fn on_the_bench_his_line_and_his_odds_are_of_the_same_kind() {
    let benched = |bats: f64, pitches: f64| {
        let mut model = model();
        model.0.get_mut(&(BOTH, HITTER)).unwrap().1 = bats;
        model.0.get_mut(&(BOTH, PITCHER)).unwrap().1 = pitches;
        let desk = drawn_by(&model, &request(BE));
        let seat = desk.grid.lineups.seats[2].iter().flatten().find(|s| s.player_id == BOTH).unwrap().cell.clone();
        (seat.expected.unwrap().stats.contains_key("outs"), seat.chance, seat.if_plays)
    };
    // 21 on the mound at 50%, and 2.4 with the bat at 90%; then hardly a start at all.
    assert_eq!(benched(0.9, 0.5), (true, Some(0.5), Some(21.0)));
    assert_eq!(benched(0.9, 0.06), (false, Some(0.9), Some(2.4)));
}

#[test]
fn on_a_day_he_does_not_pitch_his_bat_counts_for_nothing_on_the_mound() {
    let [mound, bench, bat] = [P, BE, UTIL].map(|slot| drawn_by(&nobody_pitches(), &request(slot)));
    for day in [TODAY, 2] {
        let seat = mound.grid.lineups.seats[day].iter().flatten().find(|s| s.player_id == BOTH).expect("his seat");
        let beside = matchup(&mound).days[day].rows.iter().filter_map(|r| r.you.as_ref()).find(|f| f.id == BOTH);
        assert_eq!(
            (&seat.cell.expected, &beside.and_then(|f| f.game.clone()).expect("his game").expected),
            (&None, &None)
        );
        // On the bench he is still shown with what he does.
        assert_eq!(stats(&expected(&bench, day).0)[0], ("ab", 4.0));
    }
    assert_eq!([&mound, &bench, &bat].map(|desk| ends(desk, "hr").0), [1.1, 1.1, 1.7]);
}

#[test]
fn a_week_still_has_its_end_when_only_pitchers_who_are_not_up_have_a_game_left_today() {
    let mut req = request(P);
    let over = json!({"game_status": 3, "live_fpts": 0.0, "stats": {"ab": 4.0, "h": 1.0}});
    let live = &mut req["week"]["live"];
    live["your_team"]["roster"][1]["live"] = over.clone();
    live["opponent_team"]["roster"][0]["live"] = over;
    let desk = drawn_by(&nobody_pitches(), &req);
    // Tomorrow's bats are all that is left.
    assert_eq!(ends(&desk, "hr"), (1.05, 0.2));
}

#[test]
fn a_staged_move_to_the_mound_changes_his_line_and_the_days() {
    let mut req = request(UTIL);
    let strikeouts = |desk: &DeskView| {
        let line = |day: usize| desk.grid.you[day].line.clone().expect("the day's line");
        [line(TODAY), line(2)].map(|l| (l.stat("k"), l.stat("h")))
    };
    // His hits and half of the shortstop's.
    assert_eq!(strikeouts(&drawn(&req)), [(None, Some(1.7)); 2]);
    req["choices"] = json!({"staged": {"1": {"1": P}}});
    let moved = drawn(&req);
    assert_eq!(stats(&expected(&moved, TODAY).0), [("er", 2.0), ("k", 7.0), ("outs", 18.0)]);
    assert_eq!(strikeouts(&moved)[0], (Some(7.0), Some(0.5)));
}

#[test]
fn a_day_ahead_compares_its_rates_by_what_they_are_made_of() {
    let desk = drawn(&request(P));
    let bars = &matchup(&desk).days[2].bars;
    assert_eq!(bars.iter().map(|b| b.key.as_str()).collect::<Vec<_>>(), SCORED.map(|(key, ..)| key));
    let of = |key: &str| (bar(bars, key).you, bar(bars, key).opp, bar(bars, key).leader);
    assert_eq!(of("avg"), (0.25, 0.25, None));
    assert_eq!(of("era"), (3.0, 5.4, Some(Leader::You)));
    assert_eq!(of("k"), (7.0, 5.0, Some(Leader::You)));
    // Nobody is expected to steal one: the league counts it all the same.
    assert_eq!(of("sb"), (0.0, 0.0, None));
    assert!(bars.iter().all(|b| b.projected && b.without.is_none()));
    // The home run is theirs.
    assert_eq!((desk.grid.you[2].led, desk.grid.opp[2].led), (Some(2), Some(1)));
}

#[test]
fn who_has_not_pitched_has_no_era() {
    let desk = drawn(&request(P));
    let none = |you: bool, opp: bool| Some(PerSide { you, opp });
    let monday = &matchup(&desk).days[0].bars;
    let (era, hits) = (bar(monday, "era"), bar(monday, "avg"));
    assert_eq!((&era.without, era.leader), (&none(true, true), None));
    assert_eq!((hits.you, hits.leader, &hits.without), (0.5, Some(Leader::You), &None));
    assert_eq!((desk.grid.you[0].led, desk.grid.opp[0].led), (Some(2), Some(0)));
    // So far this week only theirs have: the matchup sends your 0, which doesn't lead their 4.50.
    let week = bar(&matchup(&desk).bars, "era");
    assert_eq!((&week.without, week.leader, week.opp), (&none(true, false), None, 4.5));
    let now = desk.race.columns.last().expect("today's standing");
    let era = now.cells["era"];
    assert_eq!((era.you, era.opp, era.leader), (None, Some(4.5), None));
}

#[test]
fn a_game_over_without_him_reads_as_one_he_sat_out() {
    let mut req = request(UTIL);
    let row = |stats: Value| json!({"game_status": 3, "live_fpts": 0.0, "stats": stats});
    let roster = &mut req["week"]["live"]["your_team"]["roster"];
    (roster[0]["live"], roster[1]["live"]) = (row(json!({})), row(json!({"ab": 3.0})));
    let desk = drawn(&req);
    let state = |id: i64| {
        let seat = desk.grid.lineups.seats[TODAY].iter().flatten().find(|s| s.player_id == id).expect("his seat");
        (seat.cell.state, seat.cell.counts)
    };
    assert_eq!((state(BOTH), state(SHORTSTOP)), ((CellState::Dnp, false), (CellState::Final, true)));
}

#[test]
fn who_sat_out_has_no_points_in_the_matchup_and_leads_no_spot() {
    let mut req = request(UTIL);
    let live = &mut req["week"]["live"];
    let row = |fpts: f64, stats: Value| json!({"game_status": 3, "live_fpts": fpts, "stats": stats});
    live["your_team"]["roster"][0]["live"] = row(0.0, json!({}));
    live["your_team"]["roster"][1]["live"] = row(0.5, json!({"ab": 3.0, "h": 1.0}));
    live["opponent_team"]["roster"][0]["live"] = row(0.0, json!({}));
    let desk = drawn(&req);
    let today = &matchup(&desk).days[TODAY];
    let his = |f: &Fighter| (f.counts, f.fpts, f.projected);
    let (sat, played) = ((false, None, false), (true, Some(0.5), false));
    let shortstops = today.rows.iter().find(|r| r.slot == "SS").expect("the spot at short");
    let (you, opp) = (shortstops.you.as_ref().expect("yours"), shortstops.opp.as_ref().expect("theirs"));
    assert_eq!((his(you), his(opp), shortstops.edge), (played, sat, Some(Leader::You)));
    let hitter = today.rows.iter().filter_map(|r| r.you.as_ref()).find(|f| f.id == BOTH).expect("yours");
    assert_eq!((his(hitter), today.you.done, today.opp.done), (sat, 1, 0));
}
