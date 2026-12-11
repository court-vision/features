//! The HTTP side: the token, the answers, and the Go generator's route.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use optimizer::server::{router, Config};
use optimizer::stream_line::{matchup_line, LineRequest};
use optimizer::trade_find::{find_trades, TradeRequest};

fn app(token: Option<&str>) -> axum::Router {
    router(Config { token: token.map(String::from), permits: Arc::new(Semaphore::new(2)), engine: None })
}

async fn call(app: axum::Router, method: &str, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = app.oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// One spot over two days: the free agent beats the holder on both.
fn plan_request() -> Value {
    json!({
        "holders": [{"player_id": 1, "values": [5.0, 5.0], "eligible": [11]}],
        "candidates": [{"player_id": 2, "values": [20.0, 20.0], "eligible": [11]}],
        "rest_by_day": [[], []],
        "slot_counts": [[11, 1]],
        "adds": 1,
    })
}

#[tokio::test]
async fn health_answers_without_a_token() {
    let (status, body) = call(app(None), "GET", "/health", None, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn the_lineup_generator_is_gone() {
    let (status, body) = call(app(Some("t")), "POST", "/generate-lineup", None, json!({})).await;
    assert_eq!(status, StatusCode::GONE);
    assert!(body["error"].as_str().unwrap().contains("retired"));
}

#[tokio::test]
async fn a_plan_needs_the_token() {
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", None, plan_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ke"), plan_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // the token is checked before the body is read
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", None, json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // without its own token the service never runs open
    let (status, _) = call(app(None), "POST", "/v1/stream/plan", Some(""), plan_request()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn a_plan_comes_back_as_the_backend_reads_it() {
    let (status, plan) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), plan_request()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plan["spots"], json!([[2, 2]]));
    assert_eq!(plan["switches"], json!([{"day": 0, "spot": 0, "drop_id": 1, "add_id": 2}]));
    assert_eq!((plan["value"].as_f64(), plan["hold_value"].as_f64()), (Some(40.0), Some(10.0)));
    assert_eq!((plan["adds"].as_u64(), plan["optimal"].as_bool()), (Some(1), Some(true)));
    assert_eq!(plan["considered"], json!([2]));
}

#[tokio::test]
async fn a_bad_request_is_refused_with_the_planners_reason() {
    let mut req = plan_request();
    req["holders"] = json!([]);
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "there must be at least one spot");
    // inputs the backend never sends, refused before any work
    for (field, value, reason) in [
        ("slot_counts", json!([[11, 1], [11, 1]]), "a slot can be listed only once"),
        ("slot_counts", json!([[11, 1_000_000_000_000_i64]]), "a lineup can have at most 64 seats"),
        ("time_limit", json!(-1.0), "time_limit can't be negative"),
        (
            "candidates",
            json!([{"player_id": 2, "values": [1e307, 20.0], "eligible": [11]}]),
            "a value must be a number of points no bigger than 1000000",
        ),
        (
            "rest_by_day",
            json!([[{"player_id": 3, "value": -1e9, "eligible": [11]}], []]),
            "a value must be a number of points no bigger than 1000000",
        ),
    ] {
        let mut req = plan_request();
        req[field] = value;
        let (status, body) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), req).await;
        assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some(reason)));
    }
}

/// Two matchups of two days: a weak player against a free agent who plays every day, and a waiver
/// claim who clears for the second matchup.
fn line_request() -> Value {
    json!({
        "days": [100, 101, 102, 103],
        "players": [
            {"player_id": 1, "per_game": 40.0, "eligible": [0, 11], "values": [40.0, 0.0, 40.0, 40.0]},
            {"player_id": 2, "per_game": 8.0, "eligible": [11], "values": [8.0, 8.0, 0.0, 8.0]},
            {"player_id": 3, "per_game": 30.0, "eligible": [11], "protected": true, "values": [30.0, 30.0, 30.0, 0.0]},
            {"player_id": 4, "per_game": 50.0, "eligible": [11], "on_ir": true, "values": [0.0, 0.0, 0.0, 0.0]}
        ],
        "free_agents": [
            {"player_id": 10, "eligible": [11], "values": [20.0, 20.0, 15.0, 0.0], "games": [1.0, 1.0, 0.75, 0.0]},
            {"player_id": 11, "eligible": [0, 11], "available_on": 102, "values": [25.0, 25.0, 25.0, 25.0],
             "games": [1.0, 1.0, 1.0, 1.0]}
        ],
        "matchups": [{"start": 0, "end": 2, "adds": 1}, {"start": 2, "end": 4, "adds": 2}],
        "slot_counts": [[11, 2], [0, 1], [12, 3]],
        "max_lanes": 6
    })
}

#[tokio::test]
async fn a_window_s_line_is_each_matchup_s_line_solved_at_once() {
    let body = line_request();
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/line", None, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, out) = call(app(Some("t0ken")), "POST", "/v1/stream/line", Some("t0ken"), body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let req: LineRequest = serde_json::from_value(body).unwrap();
    for m in 0..2 {
        let one_by_one = serde_json::to_value(matchup_line(&req, m).unwrap()).unwrap();
        assert_eq!(out["matchups"][m], one_by_one, "matchup {m}");
    }
    // the second matchup streams player 2's spot with the claim, who clears on its first day
    assert_eq!(out["matchups"][1]["streamed"], json!([2]));
    assert!(out["matchups"][1]["line"].as_f64().unwrap() > 0.0);
    assert!(out["solves"].as_u64().unwrap() >= 2);
}

#[tokio::test]
async fn a_window_the_backend_never_sends_is_refused() {
    for (field, value, reason) in [
        ("matchups", json!([{"start": 2, "end": 9, "adds": 1}]), "a matchup's days must be a run of the window's days"),
        (
            "free_agents",
            json!([{"player_id": 10, "eligible": [11], "values": [1.0], "games": [1.0]}]),
            "every player needs a value for each day of the window",
        ),
        ("max_lanes", json!(99), "max_lanes can be at most 16"),
        ("days", json!([100, 102, 103, 104]), "a matchup's days must be consecutive"),
        ("rehold_after", json!(0), "rehold_after must be at least 1 day, not 0"),
    ] {
        let mut req = line_request();
        req[field] = value;
        let (status, body) = call(app(Some("t0ken")), "POST", "/v1/stream/line", Some("t0ken"), req).await;
        assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some(reason)));
    }
}

/// Two teams of two over two days and one seat: 4 one-for-ones, and 2 one-for-twos (each of yours
/// is worth more than both of theirs).
fn trades_request() -> Value {
    let p = |key: i64, name: &str, value: f64, worth: f64, ev: Value| json!({"key": key, "espn_id": key, "name": name, "value": value, "worth": worth, "seats": [0], "ev": ev});
    json!({
        "days": 2,
        "seats": 1,
        "players": [
            p(1, "Ace", 30.0, 600.0, json!([[0, 30.0], [1, 30.0]])),
            p(2, "Deuce", 25.0, 500.0, json!([[0, 25.0]])),
            p(3, "Trey", 20.0, 400.0, json!([[1, 20.0]])),
            p(4, "Quad", 10.0, 200.0, json!([[1, 10.0]])),
        ],
        "rosters": [{"league_team_id": 1, "players": [0, 1]}, {"league_team_id": 2, "players": [2, 3]}],
        "free_agents": [],
        "mine": 1,
        "limit": 2,
        "min_total": 1.0
    })
}

#[tokio::test]
async fn a_trade_search_answers_with_its_players_by_index() {
    let body = trades_request();
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/trades/find", None, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, out) = call(app(Some("t0ken")), "POST", "/v1/trades/find", Some("t0ken"), body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let req: TradeRequest = serde_json::from_value(body).unwrap();
    let mut direct = serde_json::to_value(find_trades(&req).unwrap()).unwrap();
    direct["ms"] = out["ms"].clone();
    assert_eq!(out, direct);
    assert!(out["ms"].as_f64().unwrap() >= 0.0);
    assert_eq!(out["tried"], json!(6));
}

#[tokio::test]
async fn a_trade_search_the_backend_never_sends_is_refused() {
    for (field, value, reason) in [
        ("seats", json!(0), "a lineup needs 1 to 64 seats"),
        ("seats", json!(1u64 << 63), "a lineup needs 1 to 64 seats"),
        ("partner", json!(1), "That team isn't another team in your league"),
        ("mine", json!(9), "your team must be one of the league's"),
        ("free_agents", json!([0]), "a player can be on one roster or among the free agents, once"),
        ("min_total", json!(-1.0), "min_total must be a positive number"),
        ("kept", json!(0), "kept and per_player must be at least 1"),
    ] {
        let mut req = trades_request();
        req[field] = value;
        let (status, body) = call(app(Some("t0ken")), "POST", "/v1/trades/find", Some("t0ken"), req).await;
        assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some(reason)), "{field}");
    }
    let mut late = trades_request();
    late["players"][1]["ev"] = json!([[1, 25.0], [0, 25.0]]);
    let mut more = trades_request();
    more["players"][1]["ev"] = json!([[0, 25.5]]);
    // Ace on both teams: a second copy of him, on the other roster
    let mut twice = trades_request();
    let ace = twice["players"][0].clone();
    twice["players"].as_array_mut().unwrap().push(ace);
    twice["rosters"][1]["players"] = json!([2, 3, 4]);
    let mut crowded = trades_request();
    crowded["rosters"] = json!((0..33).map(|t| json!({"league_team_id": t + 1, "players": []})).collect::<Vec<_>>());
    crowded["rosters"][0]["players"] = json!([0, 1]);
    for (req, reason) in [
        (late, "a player's days must be the window's, ascending"),
        (more, "a player's points on a day can't be more than his points a game"),
        (twice, "a player can be on one team's roster only"),
        (crowded, "a league can have at most 32 teams of 50 players"),
    ] {
        let (status, body) = call(app(Some("t0ken")), "POST", "/v1/trades/find", Some("t0ken"), req).await;
        assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some(reason)));
    }
}

#[test]
fn a_partners_plain_drop_can_go_on_worth_alone() {
    // Quad scores more a game than the free agent but is worth less over the rest of the season,
    // and sits behind Trey: the old plain rule keeps him, backend#178's drops him
    let mut body = trades_request();
    body["players"].as_array_mut().unwrap().push(
        json!({"key": 5, "espn_id": 5, "name": "Fiver", "value": 8.0, "worth": 300.0, "seats": [0], "ev": [[0, 8.0]]}),
    );
    body["free_agents"] = json!([4]);
    body["plain_partners"] = json!(true);
    let moves = |worth_only: bool| {
        let mut b = body.clone();
        b["plain_worth_only"] = json!(worth_only);
        let req: TradeRequest = serde_json::from_value(b).unwrap();
        serde_json::to_value(find_trades(&req).unwrap()).unwrap()["partner_free_agent_moves"].clone()
    };
    assert_eq!(moves(false), json!([]));
    let moved = moves(true);
    assert_eq!((&moved[0]["league_team_id"], &moved[0]["add"], &moved[0]["drop"]), (&json!(2), &json!(4), &json!(3)));
}

/// The engine's routes need the token too, and without a database the engine is off: 503.
#[tokio::test]
async fn the_engine_is_off_without_a_database() {
    let (status, _) = call(app(Some("t")), "GET", "/v1/state", None, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for (method, path, body) in [
        ("GET", "/v1/state", Value::Null),
        ("GET", "/v1/players/1641705/explain", Value::Null),
        ("GET", "/v1/changes?since=1", Value::Null),
        ("POST", "/v1/lines", json!({"players": [1641705], "start": "2026-12-06", "end": "2026-12-08"})),
        ("GET", "/v1/rows", Value::Null),
    ] {
        let (status, answer) = call(app(Some("t")), method, path, Some("t"), body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(answer["error"].as_str().unwrap().contains("DATABASE_URL"), "{path}");
    }
    // cron-runner's events are taken and dropped, so they do not pile up while the engine is off
    let events = json!({"trigger": "event", "events": [{"id": 1, "kind": "verdict.changed", "keys": {}, "at": "x"}]});
    let (status, _) = call(app(Some("t")), "POST", "/v1/rerun", None, events.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", "/v1/rerun", Some("t"), events).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({"skipped": "engine off", "events": 1}));
    // a clock run (the day turning) sends an empty body under its JSON content type
    let req = Request::builder()
        .method("POST")
        .uri("/v1/rerun")
        .header("content-type", "application/json")
        .header("authorization", "Bearer t");
    let res = app(Some("t")).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"skipped": "engine off", "events": 0}));
    // and anything else that is not a batch of events is refused
    let (status, _) = call(app(Some("t")), "POST", "/v1/rerun", Some("t"), json!([1, 2])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// With an engine that has built nothing yet, the answer says why.
#[tokio::test]
async fn an_engine_without_a_state_says_why() {
    let engine = Arc::new(engine::service::Engine::new(engine::coefficients::bundled().unwrap()));
    let app = router(Config { token: Some("t".into()), permits: Arc::new(Semaphore::new(2)), engine: Some(engine) });
    let (status, answer) = call(app, "GET", "/v1/state", Some("t"), Value::Null).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("no state built yet"));
}

/// An engine that reads no database cannot rerun: cron-runner is told so (503) and asks again.
#[tokio::test]
async fn a_rerun_that_cannot_read_is_refused_for_a_retry() {
    let engine = Arc::new(engine::service::Engine::new(engine::coefficients::bundled().unwrap()));
    let app = router(Config { token: Some("t".into()), permits: Arc::new(Semaphore::new(2)), engine: Some(engine) });
    let (status, answer) = call(app, "POST", "/v1/rerun", Some("t"), json!({"trigger": "event", "events": []})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("reads no database"));
}
