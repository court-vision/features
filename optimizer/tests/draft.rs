//! The Draft lab's routes end to end: a small room's board valued from its request alone before
//! opening night, and priced from a morning the engine built in process once the season is on;
//! the same room's recap, and its mock seats' picks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use http_body_util::BodyExt;
use indexmap::IndexMap;
use serde_json::{json, Value};
use tower::ServiceExt;

use engine::coefficients::bundled;
use engine::contract::State;
use engine::load::Weights;
use engine::model::{BoxLine, Prior};
use engine::service::Engine;
use engine::snapshot::{build, Inputs};
use optimizer::server::{router, Config};

mod held;

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// (day, home, away): four nights played, four ahead from Dec 6.
fn schedule() -> Vec<(NaiveDate, String, String)> {
    ["2026-12-01", "2026-12-02", "2026-12-03", "2026-12-04", "2026-12-06", "2026-12-08", "2026-12-10", "2026-12-12"]
        .iter()
        .enumerate()
        .map(|(i, day)| {
            let (h, a) = if i % 2 == 0 { ("SAS", "OKC") } else { ("OKC", "SAS") };
            (d(day), h.to_string(), a.to_string())
        })
        .collect()
}

fn box_line(player_id: i64, team: &str, n: usize, day: NaiveDate, minutes: f64, pts: f64) -> BoxLine {
    // pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta
    let stats = [pts, 10.0, 3.0, 1.0, 3.0, 3.0, pts / 2.5, pts / 1.25, 2.0, 6.0, 4.0, 5.0];
    BoxLine { player_id, team: team.to_string(), game_id: format!("00226{n:05}"), game_date: day, minutes, stats }
}

/// The engine with the morning of Dec 6 built: Wemby (1) and a teammate (2) on SAS, two on OKC
/// (3, 4), and a SAS player with only a preseason projection (5).
fn engine() -> Arc<Engine> {
    let coefficients = bundled().unwrap();
    let as_of = d("2026-12-06");
    let mut lines = Vec::new();
    for (n, (day, _, _)) in schedule().iter().take(4).enumerate() {
        lines.push(box_line(1, "SAS", n, *day, 34.0, 26.0));
        lines.push(box_line(2, "SAS", n, *day, 22.0, 9.0));
        lines.push(box_line(3, "OKC", n, *day, 33.0, 30.0));
        lines.push(box_line(4, "OKC", n, *day, 24.0, 11.0));
    }
    let mut ahead: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (day, home, away) in schedule().into_iter().filter(|(day, _, _)| *day >= as_of) {
        ahead.entry(home).or_default().push(day);
        ahead.entry(away).or_default().push(day);
    }
    let prior = |minutes: f64, pts: f64| Prior {
        minutes,
        games: Some(70.0),
        per_game: [pts, 9.0, 3.0, 1.0, 2.5, 3.0, 9.0, 19.0, 2.0, 6.0, 4.0, 5.0],
    };
    let inputs = Inputs {
        season: "2026-27".to_string(),
        as_of,
        lines,
        finished: HashSet::new(),
        ahead,
        games: schedule(),
        priors: [(1, prior(33.0, 25.0)), (3, prior(34.0, 31.0)), (5, prior(18.0, 7.0))].into_iter().collect(),
        prior_source: Some("cv".to_string()),
        teams: [(5, "SAS".to_string())].into_iter().collect::<IndexMap<_, _>>(),
        ages: HashMap::from([(1, 22.9)]),
        positions: HashMap::new(),
        known: HashMap::new(),
        notes: HashMap::new(),
        analyst_notes: None,
        last_played: HashMap::new(),
        statuses: HashMap::new(),
        status_table: None,
        words: HashMap::new(),
    };
    let built = build(&inputs, &coefficients);
    let at = NaiveDateTime::new(as_of, NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    let state = State::new(7, at, &inputs, built, &coefficients, &schedule());
    let engine = Arc::new(Engine::new(Weights::bundled().unwrap()));
    engine.publish(state);
    engine
}

fn app(engine: Option<Arc<Engine>>) -> axum::Router {
    router(Config::new(Some("t".into()), 2, engine))
}

async fn call(app: axum::Router, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    post(app, "/v1/draft/board", token, body).await
}

async fn post(app: axum::Router, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method("POST").uri(path).header("content-type", "application/json");
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let res = app.oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status == StatusCode::OK {
        held::to_the_contract(path, &body, &answer);
    }
    (status, answer)
}

fn line(pts: f64, minutes: f64) -> Value {
    json!({"pts": pts, "reb": 9.0, "ast": 3.0, "stl": 1.0, "blk": 2.5, "tov": 3.0, "fgm": pts / 2.5,
           "fga": pts / 1.25, "fg3m": 2.0, "fg3a": 6.0, "ftm": 4.0, "fta": 5.0, "min": minutes, "gp": 1.0})
}

/// A two-team room for a points league: two weeks of SAS-OKC nights, three players projected
/// before the season, four with games this season, Wemby (1) already mine.
fn room(first_day: Option<&str>) -> Value {
    let night = json!(["OKC", "SAS"]);
    let off = json!([]);
    json!({
        "season": "2026-27",
        "first_day": first_day,
        "calendar": [
            {"number": 1, "start": "2026-11-30",
             "days": [off, night, night, night, night, off, night]},
            {"number": 2, "start": "2026-12-07", "days": [off, night, off, night, off, night, off]}
        ],
        "league": {
            "format": "points",
            "weights": [["pts", 1.0], ["reb", 1.2], ["ast", 1.5], ["stl", 3.0], ["blk", 3.0], ["tov", -1.0]],
            "default_weights": [["pts", 1.0], ["reb", 1.0], ["ast", 2.0], ["stl", 4.0], ["blk", 4.0], ["tov", -2.0],
                                ["fg3m", 1.0], ["fgm", 2.0], ["fga", -1.0], ["ftm", 1.0], ["fta", -1.0]],
            "league_size": 2, "rounds": 2,
            "roster_slots": [["UT", 1], ["BE", 1]],
            "playoff_weight": 2.0
        },
        "players": [
            {"player_id": 1, "line": line(25.0, 33.0), "source": "projection", "projected_gp": 70, "team": "SAS"},
            {"player_id": 3, "line": line(31.0, 34.0), "source": "projection", "projected_gp": 70, "team": "OKC"},
            {"player_id": 5, "line": line(7.0, 18.0), "source": "projection", "projected_gp": 70}
        ],
        "season_rows": [
            {"player_id": 1, "gp": 4, "line": line(26.0, 34.0), "fpts_avg": 52.0, "team": "SAS"},
            {"player_id": 2, "gp": 4, "line": line(9.0, 22.0), "fpts_avg": 30.0, "team": "SAS"},
            {"player_id": 3, "gp": 4, "line": line(30.0, 33.0), "fpts_avg": 56.0, "team": "OKC"},
            {"player_id": 4, "gp": 4, "line": line(11.0, 24.0), "fpts_avg": 32.0, "team": "OKC"}
        ],
        "people": [
            {"player_id": 1, "current_team": "SAS", "in_market": true, "rank": 2, "snapshot_rank": 2, "adp": 2.1,
             "primary": "C", "slots": ["C", "UT"]},
            {"player_id": 3, "current_team": "OKC", "in_market": true, "rank": 1, "snapshot_rank": 1, "adp": 1.3,
             "primary": "PG", "slots": ["PG", "G", "UT"]},
            {"player_id": 5, "current_team": "SAS"},
            {"player_id": 9, "current_team": "OKC", "in_market": true, "rank": 3, "snapshot_rank": 3}
        ],
        "live_injury": first_day.map(|_| json!({})),
        "room": {"my_slot": 1, "has_market": true, "front": 2, "my_next_pick": 4, "picked": [1], "mine": [1],
                 "seats": {"1": [1]}}
    })
}

fn by_id(answer: &Value) -> HashMap<i64, &Value> {
    answer["players"].as_array().unwrap().iter().map(|p| (p["player_id"].as_i64().unwrap(), p)).collect()
}

#[tokio::test]
async fn a_board_before_opening_night_answers_with_the_engine_off() {
    let (status, answer) = call(app(None), Some("t"), room(None)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["engine"].is_null());
    assert!(answer["ms"].as_f64().is_some());
    assert!(answer["in_season"].is_null());
    let players = by_id(&answer);
    // the three projected players, best first; Wemby is mine, so off the board
    assert_eq!(players.len(), 3);
    assert_eq!(players[&3]["cv_rank"], json!(1));
    assert_eq!(players[&1]["available"], json!(false));
    assert_eq!(players[&3]["value_source"], json!("projection"));
    // a player ESPN ranks that nothing values
    assert_eq!(answer["market_only"][0]["player_id"], json!(9));
    // the cards never offer a drafted player, and leave his name to the backend
    let cards = answer["recommendations"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0]["player_id"], json!(3));
    assert!(cards[0]["reason"].as_str().unwrap().contains("over replacement"));
    assert!(cards.iter().all(|c| c["player_id"] != json!(1)));
}

#[tokio::test]
async fn a_board_in_season_is_priced_from_the_engine_s_morning() {
    let (status, answer) = call(app(Some(engine())), Some("t"), room(Some("2026-12-06"))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["version"], json!(7));
    assert_eq!(answer["engine"]["as_of"], json!("2026-12-06"));
    let season = &answer["in_season"];
    assert_eq!(season["model"], json!("three-part-1"));
    assert_eq!(season["live_as_of"], json!("2026-12-06"));
    assert_eq!(season["live"], json!(5));
    let players = by_id(&answer);
    // everyone the engine carries is valued on its rows, the two with no preseason projection too
    assert_eq!(players.len(), 5);
    for id in 1..=5 {
        assert_eq!(players[&id]["value_source"], json!("live"), "player {id}");
        assert!(players[&id]["live_parts"].is_object(), "player {id}");
    }
    // four nights left from Dec 6, each at the engine's chance he plays
    let games = players[&3]["season_games"].as_f64().unwrap();
    assert!(games > 3.0 && games <= 4.0, "{games}");
    assert_eq!(players[&1]["season_gp"], json!(4));
}

#[tokio::test]
async fn a_morning_too_old_to_price_the_day_leaves_the_board_on_the_blend() {
    // the state is the morning of Dec 6: a board counting from Dec 10 can't stand on it
    let (status, answer) = call(app(Some(engine())), Some("t"), room(Some("2026-12-10"))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["engine"].is_null());
    assert_eq!(answer["in_season"]["model"], json!("season-blend-1"));
    assert_eq!(answer["in_season"]["live"], json!(0));
    let players = by_id(&answer);
    // the projected three, each blended with his four games; two games is not a season to stand on
    assert_eq!(players.len(), 3);
    assert_eq!(players[&3]["value_source"], json!("projection"));
    assert_eq!(answer["in_season"]["blended"], json!(2));
}

#[tokio::test]
async fn an_in_season_board_needs_the_engine_s_state() {
    let (status, answer) = call(app(None), Some("t"), room(Some("2026-12-06"))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("engine"));
}

#[tokio::test]
async fn a_board_the_backend_never_sends_is_refused() {
    let (status, _) = call(app(None), None, room(None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut body = room(None);
    body["league"]["format"] = json!("auction");
    let (status, answer) = call(app(None), Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));

    let (status, answer) = call(app(None), Some("t"), json!({"season": "2026-27"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));
}

// ---- the recap ---------------------------------------------------------------------------------

/// The room drafted: three picks, the second by a seat that took a player nothing values.
fn drafted(first_day: Option<&str>) -> Value {
    json!({
        "board": room(first_day),
        "picks": [
            {"overall_pick": 1, "slot": 1, "by_me": true, "player_id": 1},
            {"overall_pick": 2, "slot": 2, "player_id": 9, "espn_team_id": 4},
            {"overall_pick": 3, "slot": 2, "player_id": 3}
        ],
        "draft_type": "snake",
        "grade_basis": "cv"
    })
}

#[tokio::test]
async fn a_recap_prices_every_pick_and_grades_the_seats() {
    let (status, answer) = post(app(None), "/v1/draft/recap", Some("t"), drafted(None)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["engine"].is_null());
    assert!(answer["ms"].as_f64().is_some());
    assert_eq!(answer["graded_by"], json!("value_over_slot"));
    assert!(answer["live_as_of"].is_null());
    let picks = answer["picks"].as_array().unwrap();
    assert_eq!(picks.len(), 3);
    // Wemby went first and the board ranked him second: one rung of value given up
    assert_eq!(picks[0]["cv_rank"], json!(2));
    assert_eq!(picks[0]["surplus_cv"], json!(1));
    assert!(picks[0]["value_over_slot"].as_f64().unwrap() < 0.0);
    assert_eq!(picks[0]["team"], json!("SAS"));
    assert_eq!(picks[0]["market_rank"], json!(2));
    // a player nothing values is carried unscored, never dropped
    assert!(picks[1]["value"].is_null());
    assert_eq!(picks[1]["market_rank"], json!(3));
    assert_eq!(answer["unscored"], json!(1));
    // the best player on the board, taken third
    assert_eq!(picks[2]["cv_rank"], json!(1));
    assert_eq!(picks[2]["surplus_cv"], json!(-2));
    let seats = answer["seats"].as_array().unwrap();
    assert_eq!(seats.len(), 2);
    assert_eq!(seats[0]["is_me"], json!(true));
    assert_eq!(seats[1]["espn_team_id"], json!(4));
    assert_eq!(seats[1]["unscored"], json!(1));
    assert_eq!(seats[1]["grade"], json!("A"));
    assert_eq!(seats[0]["grade"], json!("C"));
    // a points league stands on season value
    assert!(answer["standings"][0]["value_rank"].as_f64().is_some());
    assert!(answer["standings"][0]["categories"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_recap_in_season_stands_on_the_engine_s_morning() {
    let (status, answer) = post(app(Some(engine())), "/v1/draft/recap", Some("t"), drafted(Some("2026-12-06"))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["version"], json!(7));
    assert_eq!(answer["live_as_of"], json!("2026-12-06"));
    // the same ladder as the room's board
    let (_, board) = call(app(Some(engine())), Some("t"), room(Some("2026-12-06"))).await;
    let players = by_id(&board);
    for pick in answer["picks"].as_array().unwrap().iter().filter(|p| !p["value"].is_null()) {
        let id = pick["player_id"].as_i64().unwrap();
        assert_eq!(pick["value"], players[&id]["value"], "player {id}");
        assert_eq!(pick["cv_rank"], players[&id]["cv_rank"], "player {id}");
    }

    // with no state an in-season recap is the backend's own to work out
    let (status, answer) = post(app(None), "/v1/draft/recap", Some("t"), drafted(Some("2026-12-06"))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
}

#[tokio::test]
async fn a_recap_the_backend_never_sends_is_refused() {
    let (status, _) = post(app(None), "/v1/draft/recap", None, drafted(None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut body = drafted(None);
    body["grade_basis"] = json!("vibes");
    let (status, answer) = post(app(None), "/v1/draft/recap", Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));

    let (status, answer) = post(app(None), "/v1/draft/recap", Some("t"), json!({"picks": []})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));
}

// ---- the mock seats ------------------------------------------------------------------------------

/// Room 7 after my first pick: seat 2 is on the clock for picks 2 and 3, drafting off the market.
fn advance() -> Value {
    json!({
        "session_id": 7,
        "turns": [{"overall_pick": 2, "seat": 2}, {"overall_pick": 3, "seat": 2}],
        "seats": {"1": [1]},
        "position_limits": {"PG": 1},
        "drafted": [1],
        "people": [
            {"player_id": 1, "primary": "C", "coarse": "C"},
            {"player_id": 3, "primary": "PG", "coarse": "G"},
            {"player_id": 5, "primary": "PG", "coarse": "G"},
            {"player_id": 9, "primary": "SF", "coarse": "F"}
        ],
        "candidates": [
            {"player_id": 5, "order_key": 2.4},
            {"player_id": 9, "order_key": 3.0},
            {"player_id": 3, "order_key": 1.3}
        ]
    })
}

#[tokio::test]
async fn the_mock_seats_draft_off_the_market_s_queue() {
    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), advance()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["engine"].is_null());
    assert!(answer["ms"].as_f64().is_some());
    assert_eq!(answer["by_value"], json!(false));
    assert!(answer["stopped"].is_null());
    // room 7's draws for picks 2 and 3 both take the top of the window; the second point guard
    // is past seat 2's cap, so its second pick is the forward behind him
    assert_eq!(answer["picks"], json!([{"overall_pick": 2, "player_id": 3}, {"overall_pick": 3, "player_id": 9}]));

    // a third turn finds only a player the seat can't draft
    let mut body = advance();
    body["turns"].as_array_mut().unwrap().push(json!({"overall_pick": 6, "seat": 2}));
    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["picks"].as_array().unwrap().len(), 2);
    assert_eq!(answer["stopped"], json!({"at": 6, "reason": "cap_blocked", "seat": 2}));
}

#[tokio::test]
async fn with_no_market_the_mock_seats_draft_by_the_room_s_own_board() {
    let mut body = advance();
    body["candidates"] = Value::Null;
    body["position_limits"] = json!({});
    body["board"] = room(Some("2026-12-06"));
    let (status, answer) = post(app(Some(engine())), "/v1/draft/mock", Some("t"), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["by_value"], json!(true));
    assert_eq!(answer["engine"]["version"], json!(7));
    assert_eq!(answer["live_as_of"], json!("2026-12-06"));
    // the board's own order with Wemby off it: the best player left, then the next
    let (_, board) = call(app(Some(engine())), Some("t"), room(Some("2026-12-06"))).await;
    let mut left: Vec<(i64, i64)> =
        by_id(&board).iter().filter(|(id, _)| **id != 1).map(|(id, p)| (p["cv_rank"].as_i64().unwrap(), *id)).collect();
    left.sort();
    assert_eq!(
        answer["picks"],
        json!([{"overall_pick": 2, "player_id": left[0].1}, {"overall_pick": 3, "player_id": left[1].1}])
    );

    // an in-season board with no state is the backend's own to rank
    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), body.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    // the market's queue never reads the engine, whatever board rides along
    body["candidates"] = advance()["candidates"].clone();
    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["engine"].is_null());
}

#[tokio::test]
async fn a_mock_the_backend_never_sends_is_refused() {
    let (status, _) = post(app(None), "/v1/draft/mock", None, advance()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut body = advance();
    body["candidates"] = Value::Null;
    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));

    let (status, answer) = post(app(None), "/v1/draft/mock", Some("t"), json!({"turns": []})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("DRAFT_BAD_REQUEST"));
}
