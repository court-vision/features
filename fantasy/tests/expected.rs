//! A category league's week, stat by stat (`week::expected`): what each game to come is expected to bring, what
//! a day comes to and where the week ends, from the engine's lines.

use std::collections::{BTreeMap, HashMap};

use basketball::{stat_line, MINUTES};
use chrono::NaiveDate;
use engine::model::{Line, LINE_KEYS};
use fantasy::categories::Record;
use fantasy::desk::view::{view, DeskRequest, DeskView};
use fantasy::price::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
use fantasy::week::grid::GridCell;
use fantasy::week::source::{DayGame, StatLine};
use fantasy::week::{self, WeekRequest};
use serde_json::{json, Value};

const WEMBY: i64 = 1;
const GUARD: i64 = 2;
const WING: i64 = 3;
const NBA: [(i64, i64); 3] = [(WEMBY, 1641705), (GUARD, 102), (WING, 103)];
const TODAY: usize = 2;

/// What a finished day's entry has that a later day's doesn't.
const BOX_SCORE: [&str; 8] = ["fpts", "pts", "reb", "fgm", "fga", "fg3m", "fg3a", "min"];

const G: i64 = 5;
const UT: i64 = 11;
const BE: i64 = 12;

struct Engine(HashMap<i64, (Line, f64)>);

impl Source for Engine {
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
        basketball::stats()
    }
    fn pricer(&self, scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Paid(self, scoring.clone()))
    }
    fn line_on(&self, player_id: i64, _day: NaiveDate, _kind: usize) -> Option<NightLine> {
        let (line, chance) = self.0.get(&player_id)?;
        let mut line = stat_line(line);
        line.insert(MINUTES, 30.0);
        Some(NightLine { line, chance: *chance })
    }
}

struct Paid<'a>(&'a Engine, Scoring);

impl Pricer for Paid<'_> {
    fn player(&self, id: i64) -> Option<Projected<'_>> {
        let (line, chance) = self.0 .0.get(&id)?;
        let value = stat_line(line).iter().map(|(stat, x)| self.1.weight(stat, None) * x).sum();
        let night = ByKind::only(Night { value, chance: *chance });
        Some(Projected { team: None, on: Box::new(move |_| night), per_game: value })
    }
}

/// Wembanyama 24 and 10 on 9 of 18 and sure to play; the guard 20 and 4 on 6 of 15, at 50%; their wing 18 and 6 on
/// 7 of 14.
fn engine() -> Engine {
    let line = |of: Value| -> Line { LINE_KEYS.map(|k| of[k].as_f64().unwrap_or(0.0)) };
    let players = [
        (WEMBY, json!({"pts": 24.0, "reb": 10.0, "fgm": 9.0, "fga": 18.0, "fg3m": 2.0, "fg3a": 5.0}), 1.0),
        (GUARD, json!({"pts": 20.0, "reb": 4.0, "fgm": 6.0, "fga": 15.0, "fg3m": 2.0, "fg3a": 6.0}), 0.5),
        (WING, json!({"pts": 18.0, "reb": 6.0, "fgm": 7.0, "fga": 14.0, "fg3m": 2.0, "fg3a": 8.0}), 1.0),
    ];
    Engine(players.into_iter().map(|(id, of, chance)| (nba(id), (line(of), chance))).collect())
}

fn nba(id: i64) -> i64 {
    NBA.iter().find(|(espn, _)| *espn == id).expect("a player").1
}

fn categories() -> Value {
    json!([{"key": "pts"}, {"key": "reb"}, {"key": "fg_pct", "numerator": "fgm", "denominator": "fga"},
           {"key": "fg3_pct", "numerator": "fg3m", "denominator": "fg3a"}])
}

/// Totals so far: points and field goals to them, rebounds to you.
fn totals(pts: f64, reb: f64, fgm: f64) -> Value {
    json!({"totals": {"pts": pts, "reb": reb, "fg_pct": fgm / 100.0, "fg3_pct": 0.3},
           "raw": {"fgm": fgm, "fga": 100.0, "fg3m": 9.0, "fg3a": 30.0}, "wins": 0, "losses": 0, "ties": 0})
}

/// Monday 14 December to Sunday, today Wednesday. Wembanyama starts and the guard sits. Wembanyama and the wing
/// played on Monday, and play again on Thursday and Saturday; the guard plays on Thursday.
fn request() -> Value {
    let name = |id: i64| ["Victor Wembanyama", "Guard", "Wing"][id as usize - 1];
    let entry = |id: i64, day: usize| {
        let mut e = json!({"player_id": id, "nba_player_id": nba(id), "name": name(id), "team": "SAS",
                           "position": "SG", "lineup_slot_id": if id == GUARD { BE } else { G }});
        let more = match (day, id) {
            (0, WEMBY | WING) => json!({"had_game": true, "fpts": 40.0, "pts": 30.0, "reb": 8.0, "fgm": 10.0,
                                        "fga": 20.0, "fg3m": 1.0, "fg3a": 4.0, "min": 33.0}),
            (3, _) | (5, WEMBY | WING) => json!({"has_game": true, "opponent": "vs LAL", "game_time_et": "19:30"}),
            (d, _) if d <= TODAY => json!({"had_game": false}),
            _ => json!({"has_game": false}),
        };
        e.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e
    };
    let day = |i: usize| {
        let kind = match i.cmp(&TODAY) {
            std::cmp::Ordering::Less => "past",
            std::cmp::Ordering::Equal => "today",
            std::cmp::Ordering::Greater => "future",
        };
        json!({"date": format!("2026-12-{}", 14 + i), "day_type": kind, "day_of_week": "Day", "day_index": i,
               "your_team": {"roster": [entry(WEMBY, i), entry(GUARD, i)], "roster_source": "snapshot"},
               "opponent_team": {"roster": [entry(WING, i)], "roster_source": "snapshot"}})
    };
    let board = |i: usize| {
        let player = |id: i64, slot: i64| {
            json!({"player_id": id, "nba_player_id": nba(id), "name": name(id), "team": "SAS", "position": "SG",
                   "lineup_slot_id": slot, "eligible_slot_ids": [G, UT, BE], "has_game_today": i == 3})
        };
        json!({"nba_date": format!("2026-12-{}", 14 + i), "scoring_period_id": 50 + i, "can_write": true,
               "slots": [{"slot_id": G, "slot": "G", "count": 1}, {"slot_id": BE, "slot": "BE", "count": 3}],
               "players": [player(WEMBY, G), player(GUARD, BE)]})
    };
    let side = |ids: &[i64], categories: Value| {
        let roster: Vec<Value> = ids
            .iter()
            .map(|&id| {
                json!({"player_id": id, "nba_player_id": nba(id), "name": name(id), "team": "SAS", "position": "SG",
                       "lineup_slot": if id == GUARD { "BE" } else { "G" }, "avg_points": 60.0})
            })
            .collect();
        json!({"team_name": "Team", "current_score": 1.0, "roster": roster, "categories": categories})
    };
    let item = |key: &str, rate: bool| json!({"key": key, "label": key, "you": 0.0, "opp": 0.0, "higher_is_better": true, "is_rate": rate});
    json!({
        "week": {
            "week": {"matchup_period": 9, "days": (0..7).map(day).collect::<Vec<_>>()},
            "matchup": {
                "your_team": side(&[WEMBY, GUARD], totals(300.0, 120.0, 45.0)),
                "opponent_team": side(&[WING], totals(310.0, 100.0, 47.0)),
                "scoring_format": "categories",
                "category_comparison": {"items": [item("pts", false), item("reb", false), item("fg_pct", true),
                                                  item("fg3_pct", true)]}
            },
            "boards": (0..7).map(board).collect::<Vec<_>>(),
            "today_day": TODAY
        },
        "desk": {"categories": categories()}
    })
}

fn drawn(req: &Value, engine: Option<&Engine>) -> DeskView {
    let req: DeskRequest = serde_json::from_value(req.clone()).expect("a request");
    view(&req, engine.map(|e| e as &dyn Source)).expect("a desk")
}

fn game(desk: &DeskView, id: i64, day: usize) -> &DayGame {
    desk.source.mine.iter().find(|p| p.id == id).unwrap().games[day].as_ref().unwrap()
}

fn cell(desk: &DeskView, id: i64, day: usize) -> &GridCell {
    &desk.grid.rows.iter().find(|r| r.player_id == Some(id)).unwrap().cells[day]
}

/// Points, rebounds, field goals made and tried, minutes.
fn five(line: &StatLine) -> [f64; 5] {
    [line.pts, line.reb, line.fgm, line.fga, line.min.unwrap()]
}

fn ends(desk: &DeskView) -> BTreeMap<&str, (f64, f64)> {
    let finish = desk.finish.as_ref().expect("a finish");
    finish.categories.iter().map(|c| (c.key.as_str(), (c.you, c.opp))).collect()
}

#[test]
fn a_game_to_come_has_his_line_if_he_plays_and_the_chance_he_does() {
    let desk = drawn(&request(), Some(&engine()));
    assert_eq!(five(game(&desk, WEMBY, 3).expected.as_ref().unwrap()), [24.0, 10.0, 9.0, 18.0, 30.0]);
    assert_eq!(five(game(&desk, GUARD, 3).expected.as_ref().unwrap()), [20.0, 4.0, 6.0, 15.0, 30.0]);
    assert_eq!((game(&desk, WEMBY, 3).chance, game(&desk, GUARD, 3).chance), (Some(1.0), Some(0.5)));
    // Of what a box score has no column for, only what the league scores.
    let more = &game(&desk, WEMBY, 3).expected.as_ref().unwrap().stats;
    assert_eq!(more.iter().map(|(k, x)| (k.as_str(), *x)).collect::<Vec<_>>(), [("fg3a", 5.0)]);
    // One that is over has its box score, and one he is out of nothing.
    assert!(game(&desk, WEMBY, 0).expected.is_none());
    let mut hurt = request();
    hurt["week"]["week"]["days"][3]["your_team"]["roster"][0]["injury_status"] = json!("OUT");
    let hurt = drawn(&hurt, Some(&engine()));
    let (thursday, saturday) = (game(&hurt, WEMBY, 3), game(&hurt, WEMBY, 5));
    assert!(thursday.out && thursday.expected.is_none() && thursday.chance.is_none());
    assert!(!saturday.out && saturday.expected.is_some());
}

#[test]
fn a_day_adds_up_who_counts() {
    let desk = drawn(&request(), Some(&engine()));
    let (monday, thursday) = (&desk.grid.you[0], &desk.grid.you[3]);
    assert_eq!(five(monday.line.as_ref().unwrap()), [30.0, 8.0, 10.0, 20.0, 33.0]);
    // The guard sits on Thursday, in ESPN's lineup.
    assert_eq!(five(thursday.line.as_ref().unwrap()), [24.0, 10.0, 9.0, 18.0, 30.0]);
    assert_eq!(five(desk.grid.opp[3].line.as_ref().unwrap()), [18.0, 6.0, 7.0, 14.0, 30.0]);
    // Points, rebounds and 3P% to you; both shoot 50%.
    assert_eq!((thursday.led, desk.grid.opp[3].led), (Some(3), Some(0)));
    // A box score has the threes he tried, in a league that scores them.
    assert_eq!(monday.line.as_ref().unwrap().stat("fg3_pct"), Some(0.25));
    // Monday's line and the two games ahead.
    let row = desk.grid.rows.iter().find(|r| r.player_id == Some(WEMBY)).unwrap();
    assert_eq!(five(row.line.as_ref().unwrap()), [78.0, 28.0, 28.0, 56.0, 93.0]);
}

#[test]
fn the_week_ends_at_the_totals_so_far_with_the_games_left() {
    let desk = drawn(&request(), Some(&engine()));
    let ends = ends(&desk);
    assert_eq!(ends["pts"], (348.0, 346.0));
    assert_eq!(ends["reb"], (140.0, 112.0));
    // Made again from makes and attempts: 63 of 136 against 61 of 128, and 13 of 40 against 13 of 46.
    assert_eq!(ends["fg_pct"], (0.4632, 0.4766));
    assert_eq!(ends["fg3_pct"], (0.325, 0.2826));
    assert_eq!(desk.finish.unwrap().record, Record { wins: 3, losses: 1, ties: 0 });
}

#[test]
fn a_staged_move_moves_the_finish() {
    let mut req = request();
    // The guard for Wembanyama on Thursday, which ESPN carries into Saturday.
    req["choices"] = json!({"staged": {"3": {"1": BE, "2": G}}});
    req["look"] = json!({"matchup": true});
    let desk = drawn(&req, Some(&engine()));
    // Each game at the guard's 50%, on the day and in the week, though his own row shows all of it.
    assert_eq!(ends(&desk)["pts"], (310.0, 346.0));
    assert_eq!(five(cell(&desk, GUARD, 3).expected.as_ref().unwrap()), [20.0, 4.0, 6.0, 15.0, 30.0]);
    // The week as ESPN holds it stays where it was, and a day ahead has bars of what is expected.
    let matchup = desk.matchup.unwrap();
    assert_eq!(matchup.finish.unwrap().record.wins, 3);
    let points = &matchup.days[3].bars[0];
    assert_eq!((points.key.as_str(), points.you, points.opp, points.projected), ("pts", 10.0, 18.0, true));
    let wemby = matchup.week.you.players.iter().find(|p| p.id == WEMBY).unwrap();
    assert_eq!((wemby.games, five(wemby.line.as_ref().unwrap())), (1, [30.0, 8.0, 10.0, 20.0, 33.0]));
}

#[test]
fn a_box_score_with_no_points_on_it_counts_in_the_week() {
    let mut req = request();
    let monday = req["week"]["week"]["days"][0]["your_team"]["roster"][0].as_object_mut().unwrap();
    monday.remove("fpts");
    monday.insert("stats".into(), json!({"oreb": 3.0}));
    req["look"] = json!({"matchup": true});
    let matchup = drawn(&req, Some(&engine())).matchup.unwrap();
    let wemby = matchup.week.you.players.iter().find(|p| p.id == WEMBY).unwrap();
    assert_eq!((wemby.counted, five(wemby.line.as_ref().unwrap())), (0.0, [30.0, 8.0, 10.0, 20.0, 33.0]));
}

#[test]
fn totals_so_far_that_were_not_read_are_never_guessed() {
    let without = |from: usize| {
        let mut req = request();
        for side in ["your_team", "opponent_team"] {
            req["week"]["matchup"][side]["categories"] = json!({"totals": {}, "raw": null});
        }
        req["week"]["today_day"] = Value::Null;
        for day in req["week"]["week"]["days"].as_array_mut().unwrap() {
            if from == 0 {
                day["day_type"] = json!("future");
                for side in ["your_team", "opponent_team"] {
                    for entry in day[side]["roster"].as_array_mut().unwrap() {
                        let entry = entry.as_object_mut().unwrap();
                        if entry.remove("had_game").is_some() {
                            entry.retain(|key, _| !BOX_SCORE.contains(&key.as_str()));
                            entry.insert("has_game".into(), json!(false));
                        }
                    }
                }
            }
        }
        drawn(&req, Some(&engine()))
    };
    assert!(without(TODAY).finish.is_none());
    // Nor on a week's first day, once a game that counts has begun.
    let mut first = request();
    first["week"]["today_day"] = Value::Null;
    for (i, day) in first["week"]["week"]["days"].as_array_mut().unwrap().iter_mut().enumerate() {
        day["day_type"] = json!(if i == 0 { "today" } else { "future" });
    }
    assert!(drawn(&first, Some(&engine())).finish.is_some());
    for side in ["your_team", "opponent_team"] {
        first["week"]["matchup"][side]["categories"] = json!({"totals": {}, "raw": null});
    }
    assert!(drawn(&first, Some(&engine())).finish.is_none());
    // A week that hasn't begun has none, and is all still to come.
    let ahead = without(0);
    assert_eq!(ends(&ahead)["pts"], (48.0, 36.0));
    assert_eq!(ends(&ahead)["fg_pct"], (0.5, 0.5));
}

/// The week of `request` on its first day, before a game has begun.
fn not_begun() -> Value {
    let mut req = request();
    req["week"]["today_day"] = json!(0);
    for (i, day) in req["week"]["week"]["days"].as_array_mut().unwrap().iter_mut().enumerate() {
        day["day_type"] = json!(if i == 0 { "today" } else { "future" });
        for side in ["your_team", "opponent_team"] {
            for entry in day[side]["roster"].as_array_mut().unwrap() {
                let entry = entry.as_object_mut().unwrap();
                if i <= TODAY && entry.remove("had_game").is_some() {
                    entry.retain(|key, _| !BOX_SCORE.contains(&key.as_str()));
                    entry.insert("has_game".into(), json!(false));
                }
            }
        }
    }
    req
}

#[test]
fn makes_and_attempts_that_were_not_read_are_the_box_scores() {
    // Yahoo's totals before a week's first shot: zeros, and nothing behind the rates.
    let nothing = json!({"totals": {"pts": 0.0, "reb": 0.0, "fg_pct": 0.0, "fg3_pct": 0.0}, "raw": null});
    let mut first = not_begun();
    for side in ["your_team", "opponent_team"] {
        first["week"]["matchup"][side]["categories"] = nothing.clone();
    }
    let desk = drawn(&first, Some(&engine()));
    assert_eq!(ends(&desk)["fg_pct"], (0.5, 0.5));
    assert_eq!(ends(&desk)["fg3_pct"], (0.4, 0.25));
    assert_eq!(desk.finish.unwrap().record, Record { wins: 3, losses: 0, ties: 1 });
    // Later on, Monday's: 10 of 20 and 1 of 4 to each side.
    let mut later = request();
    for side in ["your_team", "opponent_team"] {
        later["week"]["matchup"][side]["categories"]["raw"] = Value::Null;
    }
    let desk = drawn(&later, Some(&engine()));
    assert_eq!(ends(&desk)["fg_pct"], (0.5, 0.5));
    assert_eq!(ends(&desk)["fg3_pct"], (0.3571, 0.25));
}

#[test]
fn a_total_the_read_lacks_is_the_box_scores_never_a_zero() {
    let lacking = |mut req: Value| {
        for side in ["your_team", "opponent_team"] {
            let totals = &mut req["week"]["matchup"][side]["categories"]["totals"];
            totals.as_object_mut().unwrap().remove("pts");
        }
        req
    };
    // Monday's 30 to each side, with what the games left are expected to bring.
    assert_eq!(ends(&drawn(&lacking(request()), Some(&engine())))["pts"], (78.0, 66.0));
    // Without a box score that says, nobody can tell where the category stands.
    let mut unsaid = lacking(request());
    for side in ["your_team", "opponent_team"] {
        unsaid["week"]["matchup"][side]["categories"]["totals"].as_object_mut().unwrap().remove("reb");
    }
    for c in unsaid["desk"]["categories"].as_array_mut().unwrap() {
        if c["key"] == json!("reb") {
            c["key"] = json!("dd");
        }
    }
    let desk = drawn(&unsaid, Some(&engine()));
    assert_eq!(ends(&desk).keys().copied().collect::<Vec<_>>(), ["fg3_pct", "fg_pct", "pts"]);
    let record = desk.finish.unwrap().record;
    assert_eq!(record.wins + record.losses + record.ties, 3);
}

#[test]
fn a_category_nobody_can_project_is_in_neither_the_record_nor_the_totals() {
    let with_offensive_rebounds = |mut req: Value| {
        for (side, so_far) in [("your_team", 30.0), ("opponent_team", 20.0)] {
            req["week"]["matchup"][side]["categories"]["totals"]["oreb"] = json!(so_far);
        }
        let items = req["week"]["matchup"]["category_comparison"]["items"].as_array_mut().unwrap();
        items.push(json!({"key": "oreb", "label": "OREB", "you": 30.0, "opp": 20.0, "higher_is_better": true, "is_rate": false}));
        req["desk"]["categories"].as_array_mut().unwrap().push(json!({"key": "oreb"}));
        drawn(&req, Some(&engine()))
    };
    let desk = with_offensive_rebounds(request());
    assert_eq!(ends(&desk).keys().copied().collect::<Vec<_>>(), ["fg3_pct", "fg_pct", "pts", "reb"]);
    assert_eq!(desk.finish.unwrap().record, Record { wins: 3, losses: 1, ties: 0 });
    // With nobody left to play it stands as it is.
    let mut over = request();
    for day in over["week"]["week"]["days"].as_array_mut().unwrap() {
        for side in ["your_team", "opponent_team"] {
            for entry in day[side]["roster"].as_array_mut().unwrap() {
                if entry["has_game"] == json!(true) {
                    entry["has_game"] = json!(false);
                }
            }
        }
    }
    let desk = with_offensive_rebounds(over);
    assert_eq!(ends(&desk)["oreb"], (30.0, 20.0));
    assert_eq!(desk.finish.unwrap().record, Record { wins: 2, losses: 2, ties: 1 });
}

#[test]
fn a_day_nobody_can_project_leaves_no_finish() {
    let mut without_the_wing = engine();
    without_the_wing.0.remove(&nba(WING));
    let desk = drawn(&request(), Some(&without_the_wing));
    assert!(desk.finish.is_none());
    assert!(desk.grid.opp[3].line.is_none() && desk.grid.you[3].line.is_some());
    assert_eq!((desk.grid.you[3].led, desk.grid.opp[3].led), (None, None));
}

#[test]
fn nothing_is_said_without_the_model_or_in_a_points_league() {
    let bare = |desk: DeskView| {
        let text = serde_json::to_string(&desk).unwrap();
        assert!(desk.finish.is_none() && !text.contains("\"expected\""), "{text}");
        desk
    };
    let off = bare(drawn(&request(), None));
    assert!(!serde_json::to_string(&off).unwrap().contains("ifPlays"));
    assert!(off.grid.you[3].line.is_none() && off.grid.you[0].line.is_some());
    let mut points = request();
    points["week"]["matchup"]["scoring_format"] = json!("points");
    let points = bare(drawn(&points, Some(&engine())));
    assert!(points.grid.you.iter().all(|d| d.line.is_none() && d.led.is_none()));
}

/// The same week in a league that pays a point for a point and for a rebound, where each board has a player's price
/// for its day: Wembanyama 34, and the guard his 24 at 50%.
fn in_points() -> Value {
    let mut req = request();
    req["week"]["matchup"]["scoring_format"] = json!("points");
    req["desk"] = json!({"weights": {"pts": 1.0, "reb": 1.0}});
    for board in req["week"]["boards"].as_array_mut().unwrap() {
        board["players"][0]["live_night"] = json!(34.0);
        board["players"][1]["live_night"] = json!(12.0);
    }
    req
}

#[test]
fn a_points_league_has_his_points_if_he_plays_beside_what_the_lineup_counts() {
    let desk = drawn(&in_points(), Some(&engine()));
    let of = |c: &GridCell| (c.value, c.chance, c.if_plays);
    assert_eq!(of(cell(&desk, WEMBY, 3)), (Some(34.0), Some(1.0), Some(34.0)));
    assert_eq!(of(cell(&desk, GUARD, 3)), (Some(12.0), Some(0.5), Some(24.0)));
    // A game that is over says neither, and nobody's price of it changed what the lineup is worth.
    assert_eq!(of(cell(&desk, WEMBY, 0)), (Some(40.0), None, None));
    let plain = drawn(&in_points(), None);
    assert_eq!(desk.grid.projected.you, plain.grid.projected.you);
    assert_eq!((desk.gains, &desk.moves), (plain.gains, &plain.moves));
    // Without the league's weights nobody can say it.
    let mut unpaid = in_points();
    unpaid["desk"] = json!({});
    assert_eq!(of(cell(&drawn(&unpaid, Some(&engine())), GUARD, 3)), (Some(12.0), None, None));
}

#[test]
fn a_previewed_player_has_his_odds_in_the_week_asked_by_itself() {
    let facts = in_points()["week"].clone();
    let joins = |nba_id: i64| {
        let game = json!({"opp": "vs LAL", "status": "scheduled", "remaining": 1.0, "out": false});
        let games: Vec<Value> = (0..7).map(|day| if day == 5 { game.clone() } else { Value::Null }).collect();
        json!({"id": 9, "nbaId": nba_id, "name": "Free Agent", "team": "LAL", "eligible": [G, UT], "avg": 20.0,
               "games": games})
    };
    let of = |nba_id: i64| {
        let ask = json!({"incoming": [{"player": joins(nba_id), "replaces": GUARD, "from": 4}]});
        let req = json!({"facts": facts, "ask": ask, "weights": {"pts": 1.0, "reb": 1.0}});
        let req: WeekRequest = serde_json::from_value(req).expect("a request");
        let grid = week::answer(&req, Some(&engine())).expect("a week").grid;
        let cell = &grid.rows.iter().find(|r| r.player_id == Some(9)).expect("his row").cells[5];
        (cell.chance, cell.if_plays)
    };
    assert_eq!(of(nba(GUARD)), (Some(0.5), Some(24.0)));
    assert_eq!(of(999), (None, None));
}

#[test]
fn a_line_sent_back_counts_at_the_chance_beside_it() {
    let desk = drawn(&request(), Some(&engine()));
    let sent = serde_json::to_value(game(&desk, GUARD, 3)).unwrap();
    let back: DayGame = serde_json::from_value(sent).expect("the same game");
    assert_eq!(back.likely(None).map(|(line, chance)| (line.pts, chance)), Some((20.0, 0.5)));
}

#[test]
fn the_opponents_games_count_at_the_chance_they_are_played() {
    let mut req = in_points();
    req["look"] = json!({"matchup": true});
    let wing = |chance: f64| {
        let mut engine = engine();
        engine.0.get_mut(&nba(WING)).unwrap().1 = chance;
        drawn(&req, Some(&engine))
    };
    // His 24 on Thursday and on Saturday, not the 60 a game his season says.
    let sure = wing(1.0);
    assert_eq!(sure.grid.opp[3].projected, Some(24.0));
    let doubtful = wing(0.25);
    assert_eq!(doubtful.grid.opp[3].projected, Some(6.0));
    assert_eq!(sure.grid.projected.opp - doubtful.grid.projected.opp, 36.0);
    let days = &doubtful.matchup.as_ref().unwrap().days;
    let his = days[3].rows.iter().find_map(|r| r.opp.as_ref()).unwrap();
    let game = his.game.as_ref().unwrap();
    assert_eq!((his.fpts, game.chance, game.if_plays), (Some(6.0), Some(0.25), Some(24.0)));
    // One the model doesn't know keeps his season's price.
    let mut stranger = engine();
    stranger.0.remove(&nba(WING));
    assert_eq!(drawn(&req, Some(&stranger)).grid.opp[3].projected, Some(60.0));
}

#[test]
fn a_game_he_is_in_is_one_he_plays() {
    let live = |min: f64, verdict: Option<&str>| {
        let mut req = in_points();
        req["choices"] = json!({"staged": {"2": {"1": BE, "2": G}}});
        for side in ["your_team", "opponent_team"] {
            let roster = req["week"]["matchup"][side]["roster"].as_array_mut().unwrap();
            for p in roster.iter_mut().filter(|p| p["player_id"] != json!(WEMBY)) {
                p["live"] = json!({"live_fpts": 10.0, "live_pts": 10.0, "live_min": min, "game_status": 2, "period": 3,
                                   "game_clock": "0:00"});
            }
        }
        req["week"]["matchup"]["game_date"] = json!("2026-12-16");
        req["week"]["live"] = req["week"]["matchup"].clone();
        for day in ["your_team", "opponent_team"] {
            for e in req["week"]["week"]["days"][TODAY][day]["roster"].as_array_mut().unwrap() {
                e["had_game"] = json!(true);
            }
        }
        if let Some(verdict) = verdict {
            req["week"]["verdicts"] =
                json!([{"nba_player_id": nba(GUARD), "game_date": "2026-12-16", "verdict": verdict}]);
        }
        let desk = drawn(&req, Some(&engine()));
        (desk.grid.you[TODAY].projected, desk.grid.opp[TODAY].projected)
    };
    // A quarter left: the 10 he has with a quarter of his 24, where he was 50% to play before it began.
    assert_eq!(live(20.0, None), (Some(16.0), Some(16.0)));
    // Who hasn't been in it may never be, and who left it hurt won't be back.
    assert_eq!(live(0.0, None).0, Some(13.0));
    assert_eq!(live(20.0, Some("out")).0, Some(13.0));
}
