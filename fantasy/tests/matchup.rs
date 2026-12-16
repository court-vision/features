//! Parity with the backend's Python on the matchup's what-if: each case in
//! `tests/fixtures/matchup_whatifs.json.gz` (`gen_matchup.py`) is a made-up points matchup with moves
//! Dime asked for. Without the engine the port must give the backend's own `apply_moves`,
//! `points_projection` and `points_chance` figures to the cent (and refuse the moves it refuses);
//! with the case's engine, every player it prices counts his nights' expected points.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use chrono::NaiveDate;
use fantasy::matchup::{answer, points_chance, MatchupRequest, BAD};
use fantasy::price::{Night, Projected, Source, Weights};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct FixturePlayer {
    team: String,
    value: f64,
    chance: BTreeMap<NaiveDate, f64>,
}

#[derive(Deserialize)]
struct FixtureSource {
    known_from: NaiveDate,
    nights: BTreeMap<String, Vec<NaiveDate>>,
    players: HashMap<i64, FixturePlayer>,
}

impl Source for FixtureSource {
    fn known_from(&self) -> NaiveDate {
        self.known_from
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.nights.keys().map(String::as_str).collect()
    }

    fn projected(&self, player_id: i64, _weights: &Weights) -> Option<Projected> {
        let p = self.players.get(&player_id)?;
        let (value, chance) = (p.value, p.chance.clone());
        Some(Projected {
            team: Some(p.team.clone()),
            on: Box::new(move |day| Night { value, chance: chance.get(&day).copied().unwrap_or(0.0) }),
            per_game: value,
        })
    }
}

fn cases() -> Vec<Value> {
    let path = format!("{}/tests/fixtures/matchup_whatifs.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).unwrap()).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

/// The win chance is shown to 3 places; the port's error function is within 1.5e-7 of Python's.
fn chance_close(got: &Value, want: &Value) -> bool {
    match (got.as_f64(), want.as_f64()) {
        (Some(a), Some(b)) => (a - b).abs() < 1e-6,
        _ => got == want,
    }
}

fn same(n: usize, what: &str, got: &Value, want: &Value) {
    for k in ["before", "after"] {
        assert_eq!(got["you"][k].as_f64(), want["you"][k].as_f64(), "case {n} ({what}): your projection {k}");
    }
    assert_eq!(got["opponent"].as_f64(), want["opponent"].as_f64(), "case {n} ({what}): the opponent's");
    for k in ["before", "after"] {
        assert!(
            chance_close(&got["win_chance"][k], &want["win_chance"][k]),
            "case {n} ({what}): win chance {k}: {} vs {}",
            got["win_chance"][k],
            want["win_chance"][k]
        );
    }
    let (g, w) = (got["moves"].as_array().unwrap(), want["moves"].as_array().unwrap());
    assert_eq!(g.len(), w.len(), "case {n} ({what}): moves");
    for (a, b) in g.iter().zip(w) {
        for (k, v) in b.as_object().unwrap() {
            // a whole number of points comes out of Python's sum as an int
            let same = match (a[k].as_f64(), v.as_f64()) {
                (Some(x), Some(y)) => x == y,
                _ => &a[k] == v,
            };
            assert!(same, "case {n} ({what}): move {k}: {} vs {v}", a[k]);
        }
    }
}

#[test]
fn every_what_if_matches_the_backend() {
    let cases = cases();
    assert_eq!(cases.len(), 800);
    let (mut refused, mut moves, mut priced) = (0, 0, 0);
    for (n, case) in cases.iter().enumerate() {
        let req: MatchupRequest = serde_json::from_value(case["request"].clone()).unwrap();
        let source: FixtureSource = serde_json::from_value(case["source"].clone()).unwrap();
        if case["stored"] == json!("invalid") {
            for s in [None, Some(&source as &dyn Source)] {
                let err = answer(&req, s).unwrap_err();
                assert_eq!(err.code, BAD, "case {n}");
            }
            refused += 1;
            continue;
        }
        let stored = serde_json::to_value(answer(&req, None).unwrap()).unwrap();
        same(n, "stored", &stored, &case["stored"]);
        assert_eq!(stored["priced"], json!(0), "case {n}");
        let engine = serde_json::to_value(answer(&req, Some(&source)).unwrap()).unwrap();
        same(n, "engine", &engine, &case["engine"]);
        assert_eq!(engine["priced"], case["engine"]["priced"], "case {n}: priced");
        moves += case["stored"]["moves"].as_array().unwrap().len();
        priced += engine["priced"].as_u64().unwrap();
    }
    assert_eq!((refused, moves, priced), (80, 1661, 10925));
}

fn player(id: i64, value: f64, days: &[i64]) -> Value {
    json!({"player_id": id, "name": format!("P{id}"), "value": value, "game_days": days})
}

fn request() -> Value {
    json!({
        "start": "2026-12-14", "today": "2026-12-16", "last_day": 6,
        "weights": {"pts": 1.0},
        "current": [210.5, 190.0],
        "you": [player(1, 30.0, &[2, 4, 6]), player(2, 20.0, &[3, 5]), player(3, 10.0, &[2, 3, 4])],
        "opponent": [player(11, 25.0, &[2, 3, 5]), player(12, 22.0, &[4, 6])],
        "adds": [player(21, 18.0, &[3, 5, 6])],
        "moves": [{"day": 3, "add": 21, "drop": 3}]
    })
}

fn source(chance: f64) -> FixtureSource {
    let dates = |days: &[i64]| -> Vec<NaiveDate> {
        days.iter().map(|d| NaiveDate::from_ymd_opt(2026, 12, 14).unwrap() + chrono::Duration::days(*d)).collect()
    };
    let nights = BTreeMap::from([
        ("A".to_string(), dates(&[2, 4, 6])),
        ("B".to_string(), dates(&[3, 5])),
        ("C".to_string(), dates(&[2, 3, 4])),
        ("D".to_string(), dates(&[3, 5, 6])),
    ]);
    let p = |team: &str, value: f64| FixturePlayer {
        team: team.to_string(),
        value,
        chance: nights[team].iter().map(|d| (*d, chance)).collect(),
    };
    FixtureSource {
        known_from: NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
        players: HashMap::from([(1, p("A", 40.0)), (2, p("B", 20.0)), (21, p("D", 24.0))]),
        nights,
    }
}

#[test]
fn the_engine_prices_each_game_its_expected_points() {
    let req: MatchupRequest = serde_json::from_value(request()).unwrap();
    let got = answer(&req, Some(&source(0.5))).unwrap();
    // player 1: 3 games at 40 x 0.5; player 2: 2 at 10; player 3 unpriced: 3 at 10, until the drop
    // on day 3 (one game: day 2); the add: days 3, 5, 6 at 12
    assert_eq!(got.priced, 3);
    assert_eq!(got.players, 6);
    assert_eq!(got.you.before, 210.5 + 60.0 + 20.0 + 30.0);
    assert_eq!(got.you.after, 210.5 + 60.0 + 20.0 + 10.0 + 36.0);
    assert_eq!(got.opponent, 190.0 + 75.0 + 44.0);
    let m = &got.moves[0];
    assert_eq!(
        (m.add, m.add_games, m.add_points, m.drop, m.drop_games, m.drop_points),
        (Some(21), 3, 36.0, Some(3), 2, 20.0)
    );
    assert_eq!(got.win_chance.before, points_chance(210.5, 190.0, 320.5, 309.0));
    assert!(got.win_chance.after.unwrap() > got.win_chance.before.unwrap());
}

#[test]
fn a_game_in_progress_counts_for_what_is_left_of_it() {
    // today is day 2: players 1 and 3 play tonight; player 1's game is a quarter left, 3's half
    let mut req = request();
    req["you"][0]["tonight_left"] = json!(0.25);
    req["you"][2]["tonight_left"] = json!(0.5);
    req["opponent"][0]["tonight_left"] = json!(0.0);
    let req: MatchupRequest = serde_json::from_value(req).unwrap();
    let got = answer(&req, Some(&source(0.5))).unwrap();
    // player 1: tonight 20 x 0.25 + 2 games at 20; player 2: 2 at 10; player 3 (unpriced, 10 a game):
    // tonight half of one + 2 games, of which only tonight's before his drop on day 3
    assert_eq!(got.you.before, 210.5 + 5.0 + 40.0 + 20.0 + 5.0 + 20.0);
    assert_eq!(got.you.after, 210.5 + 5.0 + 40.0 + 20.0 + 5.0 + 36.0);
    // the opponent's player 11 (unpriced, 25 a game): tonight's game over in all but the box score
    assert_eq!(got.opponent, 190.0 + 50.0 + 44.0);
    // an untouched request counts tonight's games in full
    let full: MatchupRequest = serde_json::from_value(request()).unwrap();
    assert!(answer(&full, Some(&source(0.5))).unwrap().you.before > got.you.before);
}

#[test]
fn dropping_a_player_who_doesn_t_count_takes_no_points() {
    let mut req = request();
    req["you"][2]["counts"] = json!(false);
    let req: MatchupRequest = serde_json::from_value(req).unwrap();
    let got = answer(&req, None).unwrap();
    // his games still change hands, but he was off the projection already
    let m = &got.moves[0];
    assert_eq!((m.drop_games, m.drop_points), (2, 0.0));
    assert_eq!(got.you.before, 210.5 + 90.0 + 40.0);
    assert_eq!(got.you.after, 210.5 + 90.0 + 40.0 + 54.0);
}

#[test]
fn a_player_with_a_game_the_engine_doesn_t_know_keeps_his_average() {
    let mut req = request();
    req["you"][0]["game_days"] = json!([2, 4, 5]);
    let req: MatchupRequest = serde_json::from_value(req).unwrap();
    let got = answer(&req, Some(&source(1.0))).unwrap();
    assert_eq!(got.priced, 2);
    // player 1 at his stored 30 a game; player 2 at the engine's 20
    assert_eq!(got.you.before, 210.5 + 90.0 + 40.0 + 30.0);
}

#[test]
fn a_game_past_the_reach_is_priced_at_the_average() {
    let only = |days: &[i64]| {
        let mut req = request();
        req["start"] = json!("2026-11-25");
        req["today"] = json!("2026-11-25");
        req["last_day"] = json!(30);
        req["you"] = json!([player(1, 30.0, days)]);
        req["opponent"] = json!([]);
        req["adds"] = json!([]);
        req["moves"] = json!([]);
        let req: MatchupRequest = serde_json::from_value(req).unwrap();
        answer(&req, Some(&source(1.0))).unwrap().priced
    };
    // Dec 16 is 21 days on: the reach's last day; Dec 18 is past it
    assert_eq!(only(&[21]), 1);
    assert_eq!(only(&[21, 23, 25]), 0);
}

#[test]
fn nothing_scored_or_projected_has_no_win_chance() {
    assert_eq!(points_chance(0.0, 0.0, 0.0, 0.0), None);
    assert_eq!(points_chance(10.0, 0.0, 10.0, 0.0), Some(1.0));
}

#[test]
fn a_request_the_backend_never_sends_is_refused() {
    let bad = |edit: &dyn Fn(&mut Value)| {
        let mut req = request();
        edit(&mut req);
        let req: MatchupRequest = serde_json::from_value(req).unwrap();
        answer(&req, None).unwrap_err().code
    };
    assert_eq!(bad(&|r| r["last_day"] = json!(40)), BAD);
    assert_eq!(bad(&|r| r["today"] = json!("2026-12-01")), BAD);
    assert_eq!(bad(&|r| r["you"][1]["player_id"] = json!(1)), BAD);
    assert_eq!(bad(&|r| r["you"][0]["game_days"] = json!([4, 2])), BAD);
    assert_eq!(bad(&|r| r["moves"][0]["day"] = json!(7)), BAD);
    assert_eq!(bad(&|r| r["moves"][0]["add"] = json!(99)), BAD);
    assert_eq!(bad(&|r| r["moves"][0]["drop"] = json!(11)), BAD);
    assert_eq!(bad(&|r| r["adds"][0]["player_id"] = Value::Null), BAD);
    // a game day before today: that game is in the score so far
    assert_eq!(bad(&|r| r["you"][0]["game_days"] = json!([0, 2])), BAD);
    // the opponent's player added: he would count for both sides
    assert_eq!(bad(&|r| r["adds"][0]["player_id"] = json!(11)), BAD);
    // a share of tonight's game left that isn't one
    assert_eq!(bad(&|r| r["you"][0]["tonight_left"] = json!(1.5)), BAD);
    assert_eq!(bad(&|r| r["you"][0]["tonight_left"] = json!(-0.1)), BAD);
    // values that overflow a projection
    assert_eq!(bad(&|r| r["you"][0]["value"] = json!(1e308)), BAD);
    assert_eq!(bad(&|r| r["opponent"][0]["value"] = json!(1e308)), BAD);
}

#[test]
fn dates_at_the_end_of_the_calendar_are_refused_not_a_panic() {
    let mut req = request();
    let last = NaiveDate::MAX.format("%Y-%m-%d").to_string();
    req["start"] = json!(last);
    req["today"] = json!(last);
    req["you"][0]["game_days"] = json!([0]);
    let req: MatchupRequest = serde_json::from_value(req).unwrap();
    assert_eq!(answer(&req, Some(&source(1.0))).unwrap_err().code, BAD);
}

#[test]
fn only_the_game_days_left_count() {
    // today is day 2: a player with one game left, on day 2, counts it once
    let mut req = request();
    req["you"] = json!([player(1, 30.0, &[2])]);
    req["moves"] = json!([]);
    req["current"] = json!([30.0, 0.0]);
    let req: MatchupRequest = serde_json::from_value(req).unwrap();
    assert_eq!(answer(&req, None).unwrap().you.before, 60.0);
}
