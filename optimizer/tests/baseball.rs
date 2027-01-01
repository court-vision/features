//! A baseball league over HTTP: the same routes, priced on baseball's own state.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use baseball::history::Job;
use baseball::service::{Model, Pricing};
use baseball::state::{Built, Player, Work};
use baseball::stats::{at, Kind, N};
use chrono::NaiveDate;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use optimizer::server::{router, Config};

mod held;

/// Monday, and the week it opens.
const MONDAY: &str = "2027-05-03";

fn on(day: u64) -> NaiveDate {
    MONDAY.parse::<NaiveDate>().unwrap() + chrono::Days::new(day)
}

fn line(kind: Kind, of: &[(&str, f64)]) -> [f64; N] {
    let mut line = [0.0; N];
    of.iter().for_each(|(key, n)| line[at(kind, key)] = *n);
    line
}

/// One who homers so often a game and strikes out once, and plays every day.
fn hitter(homers: f64) -> [Option<Work>; 2] {
    let line = line(Kind::Hitter, &[("g", 1.0), ("pa", 4.0), ("hr", homers), ("r", homers), ("so", 1.0)]);
    let days = (0..7).map(|d| (on(d), [0.9, 0.0])).collect();
    let season = (line.map(|a_game| a_game * 6.3), 6.3);
    [Some(Work { out: false, lines: vec![(Job::Hit, line)], days, usual: [6.3, 0.0], season }), None]
}

/// One who starts on some days, six innings of so many strikeouts, and never relieves.
fn starter(strikeouts: f64, starts: &[u64]) -> [Option<Work>; 2] {
    let start = line(Kind::Pitcher, &[("p_g", 1.0), ("gs", 1.0), ("outs", 18.0), ("k", strikeouts), ("er", 2.0)]);
    let days = (0..7).map(|d| (on(d), [0.0, if starts.contains(&d) { 1.0 } else { 0.0 }])).collect();
    let lines = vec![(Job::Relieve, [0.0; N]), (Job::Start, start)];
    let n = starts.len() as f64;
    [None, Some(Work { out: false, lines, days, usual: [0.0, n], season: (start.map(|a_game| a_game * n), n) })]
}

/// San Diego plays all seven days.
fn built() -> Built {
    let player = |position: &str, work| Player { position: position.into(), team: "SD".into(), work };
    Built {
        season: 2027,
        as_of: on(0),
        nights: BTreeMap::from([("SD".to_string(), (0..7).map(on).collect())]),
        games: BTreeMap::from([("SD".to_string(), 7)]),
        players: HashMap::from([
            (1, player("SS", hitter(0.5))),
            (2, player("C", hitter(0.25))),
            (3, player("SP", starter(6.0, &[1, 6]))),
            (4, player("SP", starter(4.0, &[3]))),
            (5, player("LF", hitter(0.4))),
        ]),
        unsigned: HashMap::from([(6, Player { team: String::new(), ..player("1B", hitter(0.3)) })]),
    }
}

fn app(built: Option<Built>) -> axum::Router {
    let pricing = Pricing::new(Model::bundled().unwrap(), "postgres://nowhere".into());
    built.into_iter().for_each(|b| {
        pricing.put(b);
    });
    let mut config = Config::new(Some("t".into()), 2, None);
    config.baseball = Some(Arc::new(pricing));
    router(config)
}

async fn call(app: axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", "Bearer t")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status == StatusCode::OK {
        held::to_the_contract(path, &body, &answer);
    }
    (status, answer)
}

/// Two teams of a hitter and a pitcher, and a hitter nobody has. A strikeout costs the first and pays the second.
fn league() -> Value {
    let (bats, arms) = (["UTIL", "BE"], ["SP", "P", "BE"]);
    let player = |id: i64, slots: &[&str], slot: Option<&str>| json!({"name": format!("Player {id}"), "espn_id": id, "player_id": id, "team": "SD", "slots": slots, "slot": slot});
    let roster = |team: i64, hitter: i64, pitcher: i64| {
        json!({"league_team_id": team, "team_name": format!("Team {team}"),
               "players": [player(hitter, &bats, Some("UTIL")), player(pitcher, &arms, Some("P"))]})
    };
    let standing = |id: i64| {
        json!({"league_team_id": id, "team_name": format!("Team {id}"), "rank": id, "wins": 0, "losses": 0,
               "ties": 0, "points_for": 0.0, "points_against": 0.0})
    };
    json!({
        "sport": "mlb", "today": MONDAY,
        "weights": {"tb": 1.0, "r": 1.0, "so": -1.0, "k": 1.0, "outs": 1.0, "er": -2.0},
        "weeks": [{"number": 1, "start": MONDAY, "days": 7}], "periods": {"1": [1]},
        "current_matchup": 1, "regular_season_matchups": 1, "playoff_teams": 0, "mine": 1,
        "roster_slots": {"UTIL": 1, "P": 1, "BE": 1},
        "standings": [standing(1), standing(2)],
        "schedule": [{"matchup": 1, "home": 1, "away": 2}],
        "rosters": [roster(1, 1, 3), roster(2, 2, 4)],
        "free_agents": [player(5, &bats, None)],
        "seed": 7, "runs": 2000
    })
}

#[tokio::test]
async fn a_baseball_league_is_projected_from_baseballs_state() {
    let (status, answer) = call(app(Some(built())), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["as_of"], json!(MONDAY));
    let of = |side: &str| answer["matchups"][0][side].as_f64().unwrap();
    // a homer is 5, less the strikeout: 1.5 a game over 6.3 of them, and two starts of 20; against 0.25 and one of 18
    assert!((of("you") - 49.45).abs() < 1.5 && (of("opponent_score") - 19.6).abs() < 1.5, "{}", answer["matchups"]);
}

#[tokio::test]
async fn a_free_agent_is_worth_his_games_and_his_chance() {
    let body = json!({"league": league(), "window": {"key": "rest_of_season"}});
    let (status, answer) = call(app(Some(built())), "/v1/league/values", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let free = &answer["free_agents"][0];
    assert_eq!((free["projected"].clone(), free["team_games"].clone()), (json!(true), json!(7)));
    assert!((free["per_game"].as_f64().unwrap() - 1.0).abs() < 1e-6, "{free}");
    assert!((free["games"].as_f64().unwrap() - 6.3).abs() < 1e-6, "{free}");
}

#[tokio::test]
async fn the_days_lineup_has_who_pitches_that_day() {
    let player = |id: i64, slot: i64, eligible: &[i64]| {
        json!({"player_id": id, "nba_id": id, "name": format!("Player {id}"), "slot_id": slot, "eligible_slot_ids": eligible,
               "has_game": true, "value": 2.0})
    };
    let body = |day: u64| {
        json!({
            "day": on(day), "sport": "mlb", "weights": league()["weights"], "slot_counts": {"13": 1, "16": 3},
            "players": [player(3, 13, &[13, 14, 16]), player(4, 16, &[13, 14, 16])],
            "rules": {"active": (0..16).collect::<Vec<i64>>(), "bench": 16, "ir": 17, "out": ["OUT"], "ir_statuses": ["OUT"],
                      "doubtful": []},
            "fill": {"statuses": "espn"},
        })
    };
    let (status, answer) = call(app(Some(built())), "/v1/day/plan", body(3)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let moves = answer["fill"]["moves"].as_array().unwrap();
    let made: Vec<_> = moves.iter().map(|m| (m["role"].clone(), m["player_id"].clone())).collect();
    assert_eq!(made, [(json!("start"), json!(4)), (json!("bench"), json!(3))]);
    let (_, answer) = call(app(Some(built())), "/v1/day/plan", body(1)).await;
    assert_eq!(answer["fill"]["moves"], json!([]));
}

#[tokio::test]
async fn without_a_state_it_says_why_and_a_rerun_says_the_tables_cant_be_read() {
    let (status, answer) = call(app(None), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("baseball has no prices"), "{answer}");
    let (status, _) = call(app(None), "/v1/rerun", json!({"sport": "mlb"})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // a service with no database has nothing to build again
    let off = router(Config::new(Some("t".into()), 2, None));
    let (status, answer) = call(off, "/v1/rerun", json!({"sport": "mlb"})).await;
    assert_eq!((status, answer["skipped"].clone()), (StatusCode::OK, json!("engine off")));
}

/// A draft room of the same players for a league of two teams that start a UTIL and a pitcher.
fn room() -> Value {
    let person = |id: i64, primary: &str, slots: &[&str]| json!({"player_id": id, "primary": primary, "slots": slots, "current_team": "SD", "in_market": true, "rank": id});
    let bats = ["UTIL", "BE"];
    json!({
        "sport": "mlb", "season": "2027",
        "calendar": [{"number": 1, "start": MONDAY, "days": vec![vec!["SD"]; 7]}],
        "league": {
            "format": "points", "weights": [["tb", 1.0], ["k", 1.0], ["outs", 1.0]],
            "default_weights": [["tb", 1.0], ["k", 1.0], ["outs", 1.0]], "position_weights": {"SP": {"k": 2.0}},
            "league_size": 2, "rounds": 3, "roster_slots": [["UTIL", 1], ["P", 1], ["BE", 1]]
        },
        "people": [person(1, "SS", &bats), person(2, "C", &bats), person(3, "SP", &["SP", "P"]), person(4, "SP", &["SP", "P"]),
                   person(5, "LF", &bats), person(6, "1B", &bats), person(7, "RP", &["RP", "P"])],
        "room": {"rank_source": "cv"}
    })
}

#[tokio::test]
async fn a_draft_board_is_priced_from_baseballs_state() {
    let (status, answer) = call(app(Some(built())), "/v1/draft/board", room()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["as_of"], json!(MONDAY));
    let players = answer["players"].as_array().unwrap();
    // everybody it has a season of, the one without a team too, and not the one it knows nothing of
    assert_eq!(players.len(), 6);
    assert_eq!(answer["market_only"][0]["player_id"], json!(7));
    let of = |id: i64| players.iter().find(|p| p["player_id"] == json!(id)).unwrap();
    // two starts of 18 outs and 6 strikeouts at 2 each, and one start; both of them start for somebody
    assert_eq!((of(3)["season_value"].clone(), of(3)["over"].clone()), (json!(60.0), json!(60.0)));
    assert_eq!(of(6)["value_source"], json!("live"));
    // the third hitter is the first one left over
    assert_eq!(of(6)["over"], json!(0.0), "{players:?}");
    assert_eq!(answer["recommendations"][0]["player_id"], json!(3));
}

#[tokio::test]
async fn a_recap_and_a_mock_go_by_the_same_board() {
    let picks = json!([{"overall_pick": 1, "slot": 1, "player_id": 3}, {"overall_pick": 2, "slot": 2, "player_id": 1}]);
    let (status, answer) = call(app(Some(built())), "/v1/draft/recap", json!({"board": room(), "picks": picks})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!((answer["picks"][0]["value"].clone(), answer["live_as_of"].clone()), (json!(60.0), json!(MONDAY)));
    let turns: Vec<Value> = (1..=6).map(|n| json!({"overall_pick": n, "seat": 1 + n % 2})).collect();
    let mock = json!({"sport": "mlb", "session_id": 3, "turns": turns, "roster_slots": room()["league"]["roster_slots"],
                      "people": room()["people"], "board": room()});
    let (status, answer) = call(app(Some(built())), "/v1/draft/mock", mock).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!((answer["picks"].as_array().unwrap().len(), answer["by_value"].clone()), (6, json!(true)));
    assert_eq!(answer["engine"]["as_of"], json!(MONDAY));
}

#[tokio::test]
async fn a_draft_of_another_season_has_no_prices() {
    let mut last = room();
    last["season"] = json!("2026");
    let (status, answer) = call(app(Some(built())), "/v1/draft/board", last).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("nobody's 2026 season"), "{answer}");
}

#[tokio::test]
async fn without_a_state_a_draft_says_so() {
    let (status, answer) = call(app(None), "/v1/draft/board", room()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("baseball has no prices"), "{answer}");
}
