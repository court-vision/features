//! The HTTP side: the token, the answers, and the Go generator's route.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use optimizer::server::{router, Config};
use optimizer::stream_line::{matchup_line, LineRequest};
use optimizer::trade_find::{find_trades, TradeRequest};

mod held;

fn app(token: Option<&str>) -> axum::Router {
    router(Config::new(token.map(String::from), 2, None))
}

async fn call(app: axum::Router, method: &str, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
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
async fn hardware_isnt_for_who_has_the_tokens_of_the_other_routes() {
    let (status, _) = call(app(Some("t0ken")), "POST", "/hardware", Some("t0ken"), Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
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
async fn each_request_is_measured_by_its_route() {
    let heard = metrics_client::recording();
    call(app(Some("t0ken")), "POST", "/v1/draft/recap", Some("t0ke"), json!({})).await;
    call(app(None), "GET", "/v1/players/7/explain", None, Value::Null).await;
    // the tests beside this one ask too, but not for these with these answers
    let points = heard.points();
    let measured = |route: &str, status: &str| {
        points.iter().any(|p| {
            p.metric == "api.request"
                && p.subject.as_deref() == Some(route)
                && p.labels.as_ref().unwrap()["status"] == status
        })
    };
    assert!(measured("POST /v1/draft/recap", "401"));
    assert!(measured("GET /v1/players/{id}/explain", "503"));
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

/// Long plans take every CPU they may have for seconds: a quick question is answered meanwhile, and
/// the next plan waits its turn.
#[tokio::test]
async fn a_quick_question_never_waits_behind_the_plans() {
    let config = Config::new(Some("t".into()), 4, None);
    assert_eq!((config.permits.available_permits(), config.plans.free.available_permits()), (4, 3));
    assert_eq!(Config::new(None, 1, None).plans.free.available_permits(), 1);

    let solving = config.plans.free.clone().acquire_many_owned(3).await.unwrap();
    let plan = tokio::spawn(call(router(config.clone()), "POST", "/v1/stream/plan", Some("t"), plan_request()));
    let pool = json!({
        "categories": [{"key": "pts", "higher_is_better": true, "numerator": null, "denominator": null}],
        "rows": [{"id": 1, "line": {"pts": 26.0}, "tiebreak": 58.0}, {"id": 2, "line": {"pts": 20.0}, "tiebreak": 30.0}],
    });
    let quick = call(router(config), "POST", "/v1/stats/categories", Some("t"), pool);
    let (status, answer) = tokio::time::timeout(Duration::from_secs(10), quick).await.expect("no wait");
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!plan.is_finished());

    drop(solving);
    assert_eq!(plan.await.unwrap().0, StatusCode::OK);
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
async fn a_matchup_asked_before_is_not_solved_again() {
    let config = Config::new(Some("t0ken".into()), 2, None);
    let ask = |body: Value| call(router(config.clone()), "POST", "/v1/stream/line", Some("t0ken"), body);
    let (_, first) = ask(line_request()).await;
    assert_eq!(config.lines.kept(), 2);
    let (_, again) = ask(line_request()).await;
    assert_eq!((&again["matchups"], &again["solves"]), (&first["matchups"], &first["solves"]));

    // the window's second matchup alone, asked as a window of its own days
    let mut second = line_request();
    second["days"] = json!([102, 103]);
    second["matchups"] = json!([{"start": 0, "end": 2, "adds": 2}]);
    for (who, days) in [("players", vec!["values"]), ("free_agents", vec!["values", "games"])] {
        for player in second[who].as_array_mut().unwrap() {
            for field in &days {
                player[field].as_array_mut().unwrap().drain(..2);
            }
        }
    }
    let (_, alone) = ask(second.clone()).await;
    assert_eq!(alone["matchups"], json!([first["matchups"][1]]));
    assert_eq!(config.lines.kept(), 2);

    // one add fewer is another question
    second["matchups"][0]["adds"] = json!(1);
    let (_, fewer) = ask(second).await;
    assert_eq!(fewer["matchups"][0]["adds"], json!(1));
    assert_eq!(config.lines.kept(), 3);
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
    // gofer's events are taken and dropped, so they do not pile up while the engine is off
    let events = json!({"trigger": "event", "events": [{"id": 1, "kind": "verdict.changed", "keys": {}, "at": "x"}]});
    let (status, _) = call(app(Some("t")), "POST", "/v1/rerun", None, events.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", "/v1/rerun", Some("t"), events).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({"new_prices": false, "skipped": "engine off", "events": 1}));
    // a clock run (the day turning) sends an empty body under its JSON content type
    let req = Request::builder()
        .method("POST")
        .uri("/v1/rerun")
        .header("content-type", "application/json")
        .header("authorization", "Bearer t");
    let res = app(Some("t")).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"new_prices": false, "skipped": "engine off", "events": 0})
    );
    // and anything else that is not a batch of events is refused
    let (status, _) = call(app(Some("t")), "POST", "/v1/rerun", Some("t"), json!([1, 2])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// With an engine that has built nothing yet, the answer says why.
#[tokio::test]
async fn an_engine_without_a_state_says_why() {
    let engine = Arc::new(engine::service::Engine::new(engine::load::Weights::bundled().unwrap()));
    let app = router(Config::new(Some("t".into()), 2, Some(engine)));
    let (status, answer) = call(app, "GET", "/v1/state", Some("t"), Value::Null).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("no state built yet"));
}

/// An engine that reads no database cannot rerun: gofer is told so (503) and asks again.
#[tokio::test]
async fn a_rerun_that_cannot_read_is_refused_for_a_retry() {
    let engine = Arc::new(engine::service::Engine::new(engine::load::Weights::bundled().unwrap()));
    let app = router(Config::new(Some("t".into()), 2, Some(engine)));
    let (status, answer) = call(app, "POST", "/v1/rerun", Some("t"), json!({"trigger": "event", "events": []})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("reads no database"));
}

/// A morning built to order, and a note tried on a player: the data platform's two questions. A
/// request it never sends is refused (400) whatever the engine's state. With the engine off, an
/// engine that reads no database, or a database that can't be reached, the answer is 503, so the
/// data platform's run fails and the next one asks again.
#[tokio::test]
async fn a_morning_built_to_order_needs_a_request_it_can_read_and_a_database() {
    let morning = json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["analyst", "hand"]});
    let note = json!({"written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "minutes": 24.0});
    let tried = json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1641705, "note": note});
    // a morning with the season as the model reads it (step 6c) is the same question, read alike
    let with_reading = json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["hand"], "reading": true});
    let standing = json!({"season": "2026-27", "as_of": "2026-12-06", "notes": [{"player_id": 1641705, "note": note}]});
    let samples = json!([{"player_id": 1641705, "game_date": "2026-12-04", "status": "questionable", "played": true}]);
    let fit = json!({"samples": samples});
    let asks = [
        ("/v1/morning", &morning),
        ("/v1/morning", &with_reading),
        ("/v1/morning/try", &tried),
        ("/v1/notes/standing", &standing),
        ("/v1/status/fit", &fit),
    ];

    for (path, body) in asks {
        let (status, _) = call(app(Some("t")), "POST", path, None, body.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), body.clone()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(answer["error"].as_str().unwrap().contains("DATABASE_URL"), "{path}");
    }

    // refused before anything is read
    let refused = [
        ("/v1/morning", json!({"season": "2026", "as_of": "2026-12-06"}), "not a season"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "2026-12-06", "notes": []}), "names no build"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["hand", "hand"]}), "twice"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "2026-12-06", "source": "cv_live"}), "unknown field"),
        ("/v1/morning", json!({"season": "2026-27"}), "as_of"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "2026-12-06", "reading": "yes"}), "boolean"),
        ("/v1/morning", json!({"season": "+026-27", "as_of": "2026-12-06"}), "not a season"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "2028-01-01"}), "not a day of 2026-27"),
        ("/v1/morning", json!({"season": "2026-27", "as_of": "+262142-12-31"}), "not a day of 2026-27"),
        ("/v1/morning/try", json!({"season": "2026-27", "as_of": "2026-12-06"}), "player_id"),
        (
            "/v1/morning/try",
            json!({"season": "2026-27", "as_of": "+262142-12-31", "player_id": 1}),
            "not a day of 2026-27",
        ),
        (
            "/v1/morning/try",
            json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1, "note": {
                "written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "minutes": 60.0,
            }}),
            "note.minutes",
        ),
        (
            "/v1/morning/try",
            json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1, "note": {
                "written": "2026-12-06T09:30:00", "review_date": "2026-12-20", "games": 40,
            }}),
            "unknown field",
        ),
        (
            "/v1/notes/standing",
            json!({"season": "2026-27", "as_of": "2028-01-01", "notes": []}),
            "not a day of 2026-27",
        ),
        ("/v1/status/fit", json!({"samples": [{"player_id": 1, "status": "probable", "played": true}]}), "game_date"),
    ];
    for (path, body, why) in refused {
        let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}");
        assert!(answer["error"].as_str().unwrap().contains(why), "{path} {body}: {answer}");
    }

    // an engine fed by hand has nothing to read a morning from
    let by_hand = Arc::new(engine::service::Engine::new(engine::load::Weights::bundled().unwrap()));
    // and one whose database is not there says so: nothing listens on port 1
    let unreachable = Arc::new(engine::service::Engine::reading(
        engine::load::Weights::bundled().unwrap(),
        engine::service::Settings {
            database_url: "postgresql://nobody@127.0.0.1:1/nothing".into(),
            analyst_live: false,
            retry: std::time::Duration::from_secs(60),
            today: None,
        },
    ));
    for (engine, why) in [(by_hand, "reads no database"), (unreachable, "database unreachable")] {
        for (path, body) in asks {
            let config = Config::new(Some("t".into()), 2, Some(engine.clone()));
            let (status, answer) = call(router(config), "POST", path, Some("t"), body.clone()).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert!(answer["error"].as_str().unwrap().contains(why), "{path}: {answer}");
        }
        // asking changed nothing the other routes answer from
        assert!(engine.current().is_none());
        assert_eq!(engine.problem().as_deref(), Some("starting: no state built yet"));
    }
}

/// A stored morning scored against a night: everything it needs is in the request, so it answers
/// with the engine off, and refuses what it can't read or score.
#[tokio::test]
async fn a_stored_morning_is_scored_from_its_request_alone() {
    let line = |min: f64, pts: f64| {
        json!({"min": min, "pts": pts, "reb": 0, "ast": 0, "stl": 0, "blk": 0, "tov": 0, "fgm": 0, "fga": 0,
               "fg3m": 0, "fg3a": 0, "ftm": 0, "fta": 0})
    };
    let mut rates = line(0.0, 0.8);
    rates.as_object_mut().unwrap().remove("min");
    let raw = json!({"version": "v1", "games": 50.0, "team": "SAS", "rates": rates, "prior": "cv",
                     "timeline": [["2026-12-06", "2027-04-11", 53, 0.9, 30.0, 1.0]],
                     "parts": {"games_played": 20, "streak": 0}});
    let player = json!({"player_id": 1641705, "line": line(30.0, 24.0), "raw": raw, "age": 22.9,
                        "average": {"games": 20, "line": line(31.0, 25.0)}, "had": line(30.0, 28.0)});
    let night = json!({"as_of": "2026-12-06", "game_date": "2026-12-06", "weights": {"pts": 1.0}, "players": [player]});
    let path = "/v1/morning/score";

    let (status, _) = call(app(Some("t")), "POST", path, None, night.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), night.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!((&answer["players"], &answer["played"], &answer["versions"]), (&json!(1), &json!(1), &json!(["v1"])));
    assert_eq!(answer["score"]["points"]["off"], json!(4.0));
    assert_eq!(answer["score"]["against_average"]["points"]["average"]["off"], json!(3.0));
    assert_eq!(answer["nights"][0]["had_points"], json!(28.0));

    assert_eq!(answer["nights"][0]["line"][1], json!(30.0));
    assert_eq!((&answer["steps"], &answer["no_steps"]), (&json!(null), &json!(null)));

    // the steps behind the lines need the engine; the score does not wait for them
    let mut steps = night.clone();
    steps["steps"] = json!({"season": "2026-27"});
    let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), steps).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["score"]["points"]["off"], json!(4.0));
    assert_eq!((&answer["steps"], &answer["no_steps"]), (&json!(null), &json!("the engine is off")));

    let mut backwards = night.clone();
    backwards["game_date"] = json!("2026-12-05");
    let mut extra = night.clone();
    extra["season"] = json!("2026-27");
    for (body, why) in [(backwards, "before the morning"), (extra, "unknown field"), (json!(1), "ScoreRequest")] {
        let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(answer["error"].as_str().unwrap().contains(why), "{answer}");
    }
}

#[tokio::test]
async fn a_refit_needs_the_token_a_question_it_can_fit_and_the_engine() {
    let path = "/v1/refit";
    let preseason = json!({"version": "t", "curve": {}, "gp_beta": [], "weights": [5.0], "reg_minutes": 500.0,
                           "reg_games": 20.0, "gp_mean": 0.7, "gp_shrink": 0.5, "espn_weight": 0.5,
                           "rookie_gp_mean": 0.6});
    let ask = json!({"seasons": ["2024-25", "2025-26"], "weights": {"pts": 1.0}, "preseason": preseason});
    let (status, _) = call(app(Some("t")), "POST", path, None, ask.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), ask.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");

    let with = |key: &str, value: Value| {
        let mut ask = ask.clone();
        ask[key] = value;
        ask
    };
    for (body, why) in [
        (with("seasons", json!(["2025-26"])), "two or more"),
        (with("weights", json!({"dunks": 2.0})), "dunks"),
        (with("threads", json!(8)), "unknown field"),
    ] {
        let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(answer["error"].as_str().unwrap().contains(why), "{answer}");
    }
}

#[tokio::test]
async fn a_refits_trial_needs_the_token_a_night_and_the_engine() {
    let path = "/v1/refit/trial";
    let ask = json!({"version": 3, "season": "2026-27", "nights": ["2026-12-26"], "weights": {"pts": 1.0}});
    let (status, _) = call(app(Some("t")), "POST", path, None, ask.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), ask.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    for (key, value, why) in [
        ("nights", json!([]), "nights"),
        ("season", json!("2026"), "not a season"),
        ("weights", json!({"dunks": 2.0}), "dunks"),
        ("takes", json!(3), "unknown field"),
    ] {
        let mut body = ask.clone();
        body[key] = value;
        let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(answer["error"].as_str().unwrap().contains(why), "{answer}");
    }
}

#[tokio::test]
async fn what_has_been_tried_on_the_model_is_told_with_the_engine_off() {
    let path = "/v1/experiments";
    let (status, _) = call(app(Some("t")), "POST", path, None, json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", path, Some("t"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let ideas = answer["ideas"].as_array().unwrap();
    // whichever idea heads the list: one that goes live leaves it
    let first = &ideas[0];
    assert!(first["id"].is_string() && first["kind"] == "new", "{first}");
    let run = &first["runs"][0];
    let values = run["values"].as_object().unwrap();
    assert!(!values.is_empty() && values.values().all(Value::is_number), "{values:?}");
    assert!(!run["groups"].as_array().unwrap().is_empty());
    let mark = &run["board"][0];
    assert_eq!((&mark["when"], &mark["figure"]), (&json!("tonight"), &json!("points")));
    assert!(mark["gain"].is_number() && mark["reads"].is_string());
    assert!(answer["earlier"].as_array().unwrap().iter().any(|e| e["name"] == "Home or away"));

    let (status, _) = call(app(Some("t")), "POST", path, Some("t"), json!({"idea": first["id"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The standard league's scoring, as the data platform sends it from cv-core.
fn board_scoring() -> Value {
    json!({
        "weights": [["pts", 1.0], ["reb", 1.0], ["ast", 2.0], ["stl", 4.0], ["blk", 4.0], ["tov", -2.0],
                    ["fg3m", 1.0], ["fgm", 2.0], ["fga", -1.0], ["ftm", 1.0], ["fta", -1.0]],
        "categories": [
            {"key": "fg_pct", "higher_is_better": true, "numerator": "fgm", "denominator": "fga"},
            {"key": "ft_pct", "higher_is_better": true, "numerator": "ftm", "denominator": "fta"},
            {"key": "fg3m"}, {"key": "pts"}, {"key": "reb"}, {"key": "ast"}, {"key": "stl"}, {"key": "blk"},
            {"key": "tov", "higher_is_better": false},
        ],
    })
}

/// Five weeks, two teams that play every other day.
fn board_calendar() -> Value {
    let weeks: Vec<Value> = (0..5)
        .map(|w| {
            let start = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap() + chrono::Duration::days(7 * w);
            let days: Vec<Vec<&str>> = (0..7).map(|d| if d % 2 == 0 { vec!["AAA", "BBB"] } else { vec![] }).collect();
            json!({"number": w + 1, "start": start, "days": days})
        })
        .collect();
    json!(weeks)
}

fn board_line(scale: f64) -> Value {
    json!({"pts": 20.0 * scale, "reb": 6.0 * scale, "ast": 4.0 * scale, "stl": 1.0, "blk": 0.5, "tov": 2.0,
           "fgm": 7.5 * scale, "fga": 16.0 * scale, "fg3m": 2.0, "fg3a": 5.5, "ftm": 3.0, "fta": 4.0, "min": 32.0})
}

#[tokio::test]
async fn the_editor_s_pool_is_ranked_on_both_boards() {
    let players: Vec<Value> = (1..=30)
        .map(|i| json!({"player_id": i, "line": board_line(1.0 + i as f64 / 30.0), "games": 70, "team": "AAA"}))
        .collect();
    let body = json!({"calendar": board_calendar(), "scoring": board_scoring(), "players": players});
    let (status, _) = call(app(Some("t")), "POST", "/v1/boards/standard", None, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", "/v1/boards/standard", Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!((answer["league_size"].as_i64(), answer["rounds"].as_i64()), (Some(12), Some(13)));
    assert_eq!(answer["playoff_weight"], 2.0);
    assert_eq!(answer["playoff_weeks"], json!([1, 2, 3, 4]));
    let ranks = answer["players"].as_array().unwrap();
    assert_eq!(ranks.len(), 30);
    // the biggest line is first on both boards, in the order sent
    assert_eq!(ranks[29]["player_id"], 30);
    assert_eq!(ranks[29]["points_rank"], 1);
    assert_eq!(ranks[29]["category_rank"], 1);
    assert!(answer["ms"].as_f64().is_some());
}

#[tokio::test]
async fn the_morning_s_boards_read_the_live_rows_sent() {
    let projections: Vec<Value> =
        (1..=20).map(|i| json!({"player_id": i, "line": board_line(1.0), "projected_gp": 70, "team": "AAA"})).collect();
    let rows: Vec<Value> = (1..=20)
        .map(|i| {
            json!({"player_id": i, "team": "BBB", "line": board_line(1.0 + i as f64 / 20.0),
                         "timeline": [["2026-12-11", "2027-01-10", 15, 1.0, 32.0, 1.0]]})
        })
        .collect();
    let body = json!({
        "season": "2026-27", "today": "2026-12-11", "in_season": true, "calendar": board_calendar(),
        "scoring": board_scoring(), "projections": projections,
        "season_rows": [{"player_id": 3, "gp": 12, "totals": {"pts": 240.0, "fgm": 90.0, "fga": 190.0}, "fpts": 300.0, "team": "AAA"}],
        "current_team": {"1": "AAA", "2": null},
        "live": {"as_of": "2026-12-11", "rows": rows},
    });
    let (status, answer) = call(app(Some("t")), "POST", "/v1/boards/daily", Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["model"], "three-part-1");
    assert_eq!(answer["live_as_of"], "2026-12-11");
    assert_eq!(answer["counts"]["live"], 20);
    let first = &answer["players"][0];
    assert_eq!((first["player_id"].as_i64(), first["line_source"].as_str()), (Some(20), Some("live")));
    assert_eq!(first["season_gp"], 0);
    assert_eq!(answer["players"].as_array().unwrap().iter().find(|p| p["player_id"] == 3).unwrap()["season_gp"], 12);
}

#[tokio::test]
async fn a_board_the_data_platform_never_sends_is_refused() {
    let mut scoring = board_scoring();
    scoring["weights"] = json!([["pts", 1.0], ["fg_pct", 10.0]]);
    let body = json!({"calendar": board_calendar(), "scoring": scoring, "players": []});
    let (status, answer) = call(app(Some("t")), "POST", "/v1/boards/standard", Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], "BOARD_BAD_REQUEST");
    let (status, answer) = call(app(Some("t")), "POST", "/v1/boards/daily", Some("t"), json!({"season": 1})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], "BOARD_BAD_REQUEST");
}

#[tokio::test]
async fn a_league_s_moves_are_scored_over_their_three_windows() {
    let body = json!({
        "scoring": {"format": "points", "point_weights": [["pts", 1.0], ["reb", 1.0], ["dd", 2.0]]},
        "stats_through": "2026-12-10",
        "games": [
            {"player_id": 1641705, "date": "2026-12-08", "line": {"pts": 30.0, "reb": 12.0}},
            {"player_id": 1641705, "date": "2026-12-10", "line": {"pts": 20.0, "reb": 8.0}},
            {"player_id": 7, "date": "2026-12-08", "line": {"pts": 10.0, "reb": 2.0}},
        ],
        "moves": [{"day": "2026-12-08", "matchup_end": "2026-12-14",
                   "add": {"player_id": 1641705, "active_days": ["2026-12-10"]}, "drop": {"player_id": 7}}],
    });
    let (status, _) = call(app(Some("t")), "POST", "/v1/ledger/score", None, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, answer) = call(app(Some("t")), "POST", "/v1/ledger/score", Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let w = &answer["moves"][0];
    // the day: Wemby's 30 and 12 with a double-double (44) against 12 given up
    assert_eq!(w["day"]["add"], json!({"games": 1, "points": 44.0, "counted_games": 0, "counted_points": 0.0}));
    assert_eq!(w["day"]["net"], 32.0);
    assert_eq!(w["day"]["complete"], true);
    // the matchup runs to the 14th, past the last box score
    assert_eq!((w["matchup"]["end"].as_str(), w["matchup"]["complete"].as_bool()), (Some("2026-12-14"), Some(false)));
    assert_eq!(w["matchup"]["add"]["points"], 72.0);
    assert_eq!(w["matchup"]["add"]["counted_points"], 28.0);
    assert_eq!(w["two_weeks"]["end"], "2026-12-21");
    assert!(answer["ms"].as_f64().is_some());
}

#[tokio::test]
async fn a_ledger_the_data_platform_never_sends_is_refused() {
    let (status, answer) =
        call(app(Some("t")), "POST", "/v1/ledger/score", Some("t"), json!({"scoring": {"format": "points"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], "LEDGER_BAD_REQUEST");
    let body = json!({"scoring": {"format": "categories", "categories": []}, "moves": []});
    let (status, answer) = call(app(Some("t")), "POST", "/v1/ledger/score", Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], "LEDGER_BAD_REQUEST");
}

/// A game three quarters in: the favoured home side trails by 15 with six minutes left in the third.
fn game_chance_request() -> Value {
    json!({
        "home": {"season": {"games": 10, "margin": 50.0}, "last_season": {"games": 82, "margin": 164.0}},
        "away": {"season": {"games": 10, "margin": -50.0}, "last_season": null},
        "moments": [
            {"period": 1, "clock": "PT12M00.00S", "home_score": 0, "away_score": 0, "status": 2},
            {"period": 3, "clock": "PT06M00.00S", "home_score": 60, "away_score": 75, "status": 2},
            {"period": 3, "clock": null, "home_score": 60, "away_score": 75, "status": 2},
            {"period": 4, "clock": "PT00M00.00S", "home_score": 99, "away_score": 101, "status": 3}
        ]
    })
}

#[tokio::test]
async fn a_game_s_chances_come_back_in_its_snapshots_order() {
    let (status, body) =
        call(app(Some("t0ken")), "POST", "/v1/games/chance", Some("t0ken"), game_chance_request()).await;
    assert_eq!(status, StatusCode::OK);
    let pregame = body["pregame"].as_f64().unwrap();
    assert!(pregame > 0.6 && pregame < 0.8, "{pregame}");
    assert!(body["expected_margin"].as_f64().unwrap() > 1.7);
    let chances = body["chances"].as_array().unwrap();
    assert_eq!(chances.len(), 4);
    assert_eq!(chances[0].as_f64(), Some(pregame));
    assert!(chances[1].as_f64().unwrap() < 0.3);
    assert!(chances[2].is_null());
    assert_eq!(chances[3].as_f64(), Some(0.0));
    assert!(body["ms"].is_number());
}

#[tokio::test]
async fn a_game_chance_needs_the_token_and_its_body() {
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/games/chance", None, game_chance_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/games/chance", Some("t0ken"), json!({"home": {}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "GAME_CHANCE_BAD_REQUEST");

    let mut negative = game_chance_request();
    negative["moments"][1]["away_score"] = json!(-75);
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/games/chance", Some("t0ken"), negative).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "GAME_CHANCE_BAD_REQUEST");

    let mut unreal = game_chance_request();
    unreal["home"]["last_season"]["margin"] = json!(1e308);
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/games/chance", Some("t0ken"), unreal).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "GAME_CHANCE_BAD_REQUEST");
}

/// Wembanyama's last season in round numbers and a rookie ESPN alone projects, on coefficients that
/// leave a line as its history has it.
fn preseason_request() -> Value {
    json!({
        "target": 2026,
        "coefficients": {
            "version": "plain", "curve": {}, "gp_beta": [0.1, 0.8], "weights": [1.0, 0.0, 0.0],
            "reg_minutes": 0.0, "reg_games": 0.0, "gp_mean": 0.72, "gp_shrink": 0.0,
            "espn_weight": 0.5, "rookie_gp_mean": 0.77
        },
        "history": [{
            "player_id": 1641705, "season": 2025, "gp": 50, "minutes": 1000.0,
            "totals": {"pts": 500.0, "reb": 250.0}, "age": 22.0, "from_year": 2023
        }],
        "espn": [{"player_id": 7, "per_game": {"pts": 14.0}, "minutes": 28.0, "games": 70.0}],
        "adjustments": [{"player_id": 1641705, "id": 41, "minutes": 30.0}],
        "roster": [1641705, 7, 99]
    })
}

#[tokio::test]
async fn the_preseason_projection_is_answered_from_the_request_alone() {
    // no engine, no database: the request carries every fact
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/preseason", Some("t0ken"), preseason_request()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["target"].as_i64(), body["version"].as_str()), (Some(2026), Some("plain")));
    let players = body["players"].as_array().unwrap();
    assert_eq!(players.iter().map(|p| p["player_id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![7, 1641705]);
    assert_eq!(body["skipped"], json!([99]));
    let (rookie, wemby) = (&players[0], &players[1]);
    assert!(rookie["statistical"].is_null());
    assert_eq!(rookie["final"]["per_game"]["pts"].as_f64(), Some(14.0));
    assert_eq!(rookie["espn_weight"].as_f64(), Some(1.0));
    assert_eq!(wemby["statistical"]["minutes"].as_f64(), Some(20.0));
    assert_eq!(wemby["blended"]["per_game"]["pts"].as_f64(), Some(10.0));
    // his adjustment: 30 minutes at the same production a minute
    assert_eq!(wemby["final"]["minutes"].as_f64(), Some(30.0));
    assert_eq!(wemby["final"]["per_game"]["pts"].as_f64(), Some(15.0));
    assert_eq!(wemby["adjustment_id"].as_i64(), Some(41));
    assert!(body["ms"].is_number());
}

#[tokio::test]
async fn a_preseason_request_the_data_platform_never_sends_is_refused() {
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/preseason", None, preseason_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let refused = |body: Value| async move {
        let (status, answer) = call(app(Some("t0ken")), "POST", "/v1/preseason", Some("t0ken"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["code"], "PRESEASON_BAD_REQUEST");
        answer["error"].as_str().unwrap().to_string()
    };
    // not the request at all, a field nobody named, a total under an unknown name, a figure past any
    // season's, and a season no calendar holds to project
    refused(json!({"target": 2026})).await;
    let mut named = preseason_request();
    named["season"] = json!("2026-27");
    refused(named).await;
    let mut total = preseason_request();
    total["history"][0]["totals"]["points"] = json!(1.0);
    assert!(refused(total).await.contains("no total is called"));
    let mut figure = preseason_request();
    figure["espn"][0]["per_game"]["pts"] = json!(1e300);
    assert!(refused(figure).await.contains("not a figure"));
    let mut season = preseason_request();
    season["target"] = json!(2_000_000_000);
    assert!(refused(season).await.contains("not a year"));
    let mut twice = preseason_request();
    twice["adjustments"] = json!([{"player_id": 7, "games": 1.0}, {"player_id": 7, "games": 2.0}]);
    assert_eq!(refused(twice).await, "two adjustments for player 7");
}

#[tokio::test]
async fn a_teams_week_is_laid_out_for_the_desk_and_the_terminal() {
    let entry = |id: i64, has_game: bool| {
        json!({"player_id": id, "nba_player_id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "position": "C",
               "has_game": has_game, "opponent": "vs LAL", "game_time_et": "19:30", "injured": false})
    };
    let day = |i: i64, date: &str, dow: &str| {
        json!({"date": date, "day_type": if i == 0 { "today" } else { "future" }, "day_of_week": dow, "day_index": i,
               "your_team": {"team_name": "Paint Beasts", "roster": [entry(1, true)]},
               "opponent_team": {"team_name": "Rim Runners", "roster": []}})
    };
    let board = json!({"nba_date": "2026-12-22", "slots": [{"slot_id": 4, "slot": "C", "count": 1}, {"slot_id": 12, "slot": "BE", "count": 1}],
        "players": [{"player_id": 1, "nba_player_id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "lineup_slot_id": 4,
                     "eligible_slot_ids": [4, 11, 12, 13], "has_game_today": true, "opponent": "vs LAL", "game_time_et": "19:30",
                     "avg_points": 52.4, "live_night": 55.0}]});
    let body = json!({
        "facts": {"week": {"matchup_period": 10, "days": [day(0, "2026-12-22", "Tue"), day(1, "2026-12-23", "Wed")]},
                  "boards": [board, null], "today_day": 0},
        "ask": {},
        "terminal": {"team_id": 7, "team_name": "Paint Beasts", "tz": "America/Chicago"},
    });
    let (status, answer) = call(app(Some("t")), "POST", "/v1/week", Some("t"), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Wemby starts at C tonight on his night's price, and the week carries him forward to Wednesday.
    assert_eq!(answer["grid"]["you"][0]["projected"], 55.0);
    assert_eq!(answer["grid"]["lineups"]["seats"][1][0]["playerId"], 1);
    let tue = &answer["terminal"]["days"][0];
    assert_eq!((tue["key"].as_str(), tue["label"].as_str()), (Some("tue"), Some("Tue 12/22")));
    assert_eq!(tue["lineup"][0]["game"], json!({"state": "pre", "text": "LAL 6:30P"}));
    assert_eq!(answer["terminal"]["label"], "Paint Beasts · week 10");
    assert_eq!(answer["terminal"]["marketReady"], false);

    // With the market, its free agents are among the players an `add` can name.
    let mut with_market = body.clone();
    with_market["pool"] = json!([{"player_id": 77, "nba_player_id": 1642000, "name": "Free Agent", "team": "SAS",
        "valid_positions": ["PF", "C", "UT"], "game_days": [0], "games_remaining": 1, "avg_points_season": 20.0}]);
    with_market["market"] = json!(true);
    let (status, market) = call(app(Some("t")), "POST", "/v1/week", Some("t"), with_market.clone()).await;
    assert_eq!(status, StatusCode::OK, "{market}");
    assert_eq!(market["terminal"]["marketReady"], true);
    let named = market["terminal"]["players"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        named,
        json!({"name": "Free Agent", "team": "SAS", "pos": "PF/C", "nbaId": 1642000, "espnId": 77, "where": "fa"})
    );
    with_market["pool"] = json!(vec![json!({"player_id": 1}); 501]);
    let (status, refused) = call(app(Some("t")), "POST", "/v1/week", Some("t"), with_market).await;
    assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("WEEK_BAD_REQUEST")));

    let (status, answer) = call(
        app(Some("t")),
        "POST",
        "/v1/week",
        Some("t"),
        json!({"ask": {"view_day": 9}, "facts": {"week": {"days": [day(0, "2026-12-22", "Tue")]}}}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["code"], "WEEK_BAD_ASK");
    let (status, answer) = call(app(Some("t")), "POST", "/v1/week", Some("t"), json!({"facts": {"week": 3}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], "WEEK_BAD_REQUEST");
}

#[tokio::test]
async fn a_press_on_the_week_desk_answers_with_the_desk_it_leaves() {
    let entry = |id: i64, name: &str| {
        json!({"player_id": id, "name": name, "team": "SAS", "position": "C", "has_game": true, "opponent": "vs LAL",
               "game_time_et": "19:30", "injured": false})
    };
    let day = json!({"date": "2026-12-22", "day_type": "today", "day_of_week": "Tue", "day_index": 0,
        "your_team": {"team_name": "Paint Beasts", "roster": [entry(1, "Victor Wembanyama"), entry(2, "Luke Kornet")]},
        "opponent_team": {"team_name": "Rim Runners", "roster": []}});
    let player = |id: i64, name: &str, slot: i64, points: f64| {
        json!({"player_id": id, "name": name, "team": "SAS", "lineup_slot_id": slot, "eligible_slot_ids": [4, 11, 12, 13],
               "has_game_today": true, "opponent": "vs LAL", "game_time_et": "19:30", "avg_points": points})
    };
    let board = json!({"nba_date": "2026-12-22", "first_game_time_et": "19:00", "can_write": true,
        "slots": [{"slot_id": 4, "slot": "C", "count": 1}, {"slot_id": 12, "slot": "BE", "count": 1}],
        "players": [player(1, "Victor Wembanyama", 12, 52.0), player(2, "Luke Kornet", 4, 14.0)]});
    let agent = json!({"player_id": 77, "name": "Free Agent", "team": "SAS", "valid_positions": ["C"], "game_days": [0],
        "avg_points_last_n": 20.0, "avg_points_season": 20.0});
    let desk = json!({
        "week": {"week": {"matchup_period": 10, "days": [day]}, "boards": [board], "today_day": 0},
        "desk": {"now": "2026-12-22T12:00:00", "free_agents": [agent]},
        "choices": {},
    });
    let with = |more: Value| {
        let mut body = desk.clone();
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    let ask = |path: &'static str, body: Value| call(app(Some("t")), "POST", path, Some("t"), body);

    // Nothing staged: Wemby is on the bench, and his way into C is there to draw with what it adds.
    let (status, before) = ask("/v1/desk", desk.clone()).await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["grid"]["you"][0]["projected"], 14.0);
    let start = &before["moves"]["0"]["1"][0];
    assert_eq!(start, &json!({"slot": 4, "with": 2, "moves": [[1, 4], [2, 12]], "gain": 38.0}));

    // The press stages the swap, and the answer is the desk with it on.
    let press = with(json!({"act": {"do": "move", "day": 0, "moves": start["moves"]}}));
    let (_, after) = ask("/v1/desk", press).await;
    assert_eq!(after["choices"]["staged"], json!({"0": {"1": 4, "2": 12}}));
    assert_eq!((&after["gains"]["staged"], &after["tray"][0]["gain"]), (&json!(38.0), &json!(38.0)));

    // The market weighs the free agent for the player who costs least: he takes C from Kornet.
    let pool = with(json!({"pool": [agent], "ask": {"ask": "week"}}));
    let (status, market) = ask("/v1/desk/pool", pool).await;
    assert_eq!(status, StatusCode::OK, "{market}");
    assert_eq!((&market["rows"][0]["player"], &market["rows"][0]["best"]["drop"]), (&json!(77), &json!(2)));

    // Choices kept from another week are refused, not half applied.
    let (status, refused) = ask("/v1/desk", with(json!({"choices": {"staged": {"5": {"1": 4}}}}))).await;
    assert_eq!((status, &refused["code"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("WEEK_BAD_ASK")));
    let (status, _) = ask("/v1/desk/pool", with(json!({"ask": {"ask": "day", "day": 5}}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A board no league lays out is the backend's mistake.
    let huge = json!({"slots": [{"slot_id": 12, "slot": "BE", "count": 1_000_000_000}], "players": []});
    for path in ["/v1/desk", "/v1/desk/pool"] {
        let (status, refused) = ask(path, json!({"week": {"boards": [huge]}})).await;
        assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("WEEK_BAD_REQUEST")), "{path}");
    }
}

#[tokio::test]
async fn the_terminal_s_macros_name_players_on_the_week_as_espn_holds_it() {
    let entry = |id: i64, name: &str| {
        json!({"player_id": id, "name": name, "team": "SAS", "position": "C", "has_game": true, "opponent": "vs LAL",
               "game_time_et": "19:30", "injured": false})
    };
    let day = json!({"date": "2026-12-22", "day_type": "today", "day_of_week": "Tue", "day_index": 0,
        "your_team": {"team_name": "Paint Beasts", "roster": [entry(1, "Victor Wembanyama"), entry(2, "Luke Kornet")]},
        "opponent_team": {"team_name": "Rim Runners", "roster": []}});
    let player = |id: i64, name: &str, slot: i64, points: f64| {
        json!({"player_id": id, "name": name, "team": "SAS", "lineup_slot_id": slot, "eligible_slot_ids": [4, 11, 12, 13],
               "has_game_today": true, "opponent": "LAL", "game_time_et": "19:30", "avg_points": points})
    };
    let board = json!({"nba_date": "2026-12-22", "first_game_time_et": "19:00", "can_write": true,
        "slots": [{"slot_id": 4, "slot": "C", "count": 1}, {"slot_id": 12, "slot": "BE", "count": 2}],
        "players": [player(1, "Victor Wembanyama", 12, 52.0), player(2, "Luke Kornet", 4, 14.0)]});
    let agent = json!({"player_id": 77, "name": "Free Agent", "team": "SAS", "valid_positions": ["C", "UT"],
        "game_days": [0], "games_remaining": 1, "avg_points_last_n": 20.0, "avg_points_season": 20.0});
    let ask = |macro_ask: Value| {
        let body = json!({
            "week": {"week": {"matchup_period": 10, "days": [day]}, "boards": [board], "today_day": 0},
            "desk": {"now": "2026-12-22T12:00:00", "protected": [2]},
            "pool": [agent],
            "ask": macro_ask,
        });
        call(app(Some("t")), "POST", "/v1/terminal/macro", Some("t"), body)
    };

    // Wemby sits on the bench with a game tonight, his tip in the reader's own zone.
    let (status, bench) = ask(json!({"name": "bench", "tz": "America/Chicago"})).await;
    assert_eq!(status, StatusCode::OK, "{bench}");
    assert_eq!(bench["picks"][0]["player"]["name"], "Victor Wembanyama");
    assert_eq!(bench["picks"][0]["note"], "BE · LAL 6:30P");
    assert_eq!(bench["about"], "your bench players with a game Tue 12/22");

    // The free agent takes the open bench spot: what he adds is the week with him less without.
    let (_, fa) = ask(json!({"name": "fa", "n": 3})).await;
    assert_eq!(
        fa["picks"][0]["player"],
        json!({"name": "Free Agent", "team": "SAS", "pos": "C", "nbaId": null,
        "espnId": 77, "where": "fa"})
    );
    assert_eq!(fa["about"], "the top 1 free agents by what each adds to your week");

    // Kornet is protected, so the drop is Wemby, the one left.
    let (_, worst) = ask(json!({"name": "worst"})).await;
    assert_eq!(worst["picks"][0]["player"]["espnId"], 1);
    assert_eq!(worst["picks"][0]["note"], "52.0 a game, lowest of the 1 you can drop · not protected");

    // A macro with no day to work on says why, and a day the week doesn't have is refused.
    let (status, bad) = ask(json!({"name": "out", "day": 4})).await;
    assert_eq!((status, &bad["code"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("WEEK_BAD_ASK")));
    let (status, _) = ask(json!({"name": "best"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_terminal_reads_a_week_and_refuses_in_words() {
    let entry = |id: i64, name: &str| {
        json!({"player_id": id, "name": name, "team": "SAS", "position": "C", "has_game": true, "opponent": "vs LAL",
               "game_time_et": "19:30"})
    };
    let day = json!({"date": "2026-12-22", "day_type": "today", "day_of_week": "Tue", "day_index": 0,
        "your_team": {"team_name": "Paint Beasts", "roster": [entry(1, "Victor Wembanyama")]},
        "opponent_team": {"team_name": "Rim Runners", "roster": []}});
    let ask = |week: Value, ask: Value| {
        let game = json!({"game_id": "1", "home_team": "SAS", "away_team": "LAL", "status": "scheduled", "start_time_et": "19:30"});
        let body = json!({"week": week, "games": [game], "ask": ask, "tz": "America/Chicago"});
        call(app(Some("t")), "POST", "/v1/terminal/read", Some("t"), body)
    };
    let week = json!({"week": {"matchup_period": 10, "days": [day]}});

    let (status, matchup) = ask(week.clone(), json!({"what": "matchup"})).await;
    assert_eq!(status, StatusCode::OK, "{matchup}");
    assert_eq!((&matchup["you"]["name"], &matchup["day"]["key"]), (&json!("Paint Beasts"), &json!("tue")));

    let (_, night) = ask(week.clone(), json!({"what": "games", "date": "2026-12-22"})).await;
    assert_eq!(night["games"][0]["when"], "6:30P");
    assert_eq!(night["games"][0]["you"][0]["player"]["name"], "Victor Wembanyama");
    // Outside a team there is no week, only the night.
    let (status, night) = ask(json!({}), json!({"what": "games", "date": "2026-12-22"})).await;
    assert_eq!((status, &night["games"][0]["you"]), (StatusCode::OK, &json!([])));

    let (status, refused) = ask(week.clone(), json!({"what": "free_agents", "pos": "QB"})).await;
    assert_eq!((status, &refused["code"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("WEEK_BAD_ASK")));
    assert_eq!(refused["error"], "no position QB: PG, SG, SF, PF, C, G or F");
    let (status, _) = ask(week, json!({"what": "draft"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_week_ask_is_held_to_the_weeks_days_and_a_leagues_board() {
    let ask = |facts: Value, ask: Value| async move {
        let (status, answer) =
            call(app(Some("t")), "POST", "/v1/week", Some("t"), json!({"facts": facts, "ask": ask})).await;
        (status, answer["code"].as_str().map(str::to_owned))
    };
    let empty = json!({"week": {"days": []}});
    // An empty week answers its own day 0, so the desk may send that back; any other day is refused.
    assert_eq!(ask(empty.clone(), json!({"view_day": 0})).await.0, StatusCode::OK);
    let (status, code) = ask(empty, json!({"view_day": 1})).await;
    assert_eq!((status, code.as_deref()), (StatusCode::UNPROCESSABLE_ENTITY, Some("WEEK_BAD_ASK")));

    let one_day = json!({"week": {"days": [{"date": "2026-12-22", "day_type": "today", "day_of_week": "Tue", "day_index": 0,
        "your_team": {"team_name": "Paint Beasts", "roster": []}, "opponent_team": {"team_name": "Rim Runners", "roster": []}}]}});
    let wemby = json!({"id": 1, "name": "Victor Wembanyama", "team": "SAS", "nbaId": 1641705, "avg": 52.4, "dayAvg": [null],
        "injury": null, "eligible": [4, 11, 12, 13], "games": [null]});
    for (from, until) in [(json!(1), Value::Null), (json!(0), json!(2))] {
        let incoming = json!([{"player": wemby, "replaces": 2, "from": from, "until": until}]);
        let (status, code) = ask(one_day.clone(), json!({"incoming": incoming})).await;
        assert_eq!(
            (status, code.as_deref()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("WEEK_BAD_ASK")),
            "{from} {until}"
        );
    }
    let incoming = json!([{"player": wemby, "replaces": 2, "from": 0, "until": 1}]);
    assert_eq!(ask(one_day.clone(), json!({"incoming": incoming})).await.0, StatusCode::OK);

    // A board no league lays out is the backend's mistake, refused before a seat is built.
    for slots in [
        json!([{"slot_id": 12, "slot": "BE", "count": 1_000_000_000}]),
        json!([{"slot_id": 4, "slot": "C", "count": -1}]),
    ] {
        let facts =
            json!({"week": one_day["week"], "boards": [{"nba_date": "2026-12-22", "slots": slots, "players": []}]});
        let (status, code) = ask(facts, json!({})).await;
        assert_eq!((status, code.as_deref()), (StatusCode::BAD_REQUEST, Some("WEEK_BAD_REQUEST")));
    }
    let seats =
        |n: i64| json!([{"slot_id": 11, "slot": "UT", "count": n}, {"slot_id": 12, "slot": "BE", "count": 64 - n}]);
    let facts =
        json!({"week": one_day["week"], "boards": [{"nba_date": "2026-12-22", "slots": seats(10), "players": []}]});
    assert_eq!(ask(facts, json!({})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_terminal_s_writes_are_planned_on_the_week_as_espn_holds_it() {
    let entry = |id: i64, name: &str| {
        json!({"player_id": id, "name": name, "team": "SAS", "position": "C", "has_game": true, "opponent": "vs LAL",
               "game_time_et": "19:30", "injured": false})
    };
    let day = |date: &str, kind: &str, dow: &str, i: usize| {
        json!({"date": date, "day_type": kind, "day_of_week": dow, "day_index": i,
            "your_team": {"team_name": "Paint Beasts", "roster": [entry(1, "Victor Wembanyama"), entry(2, "Luke Kornet")]},
            "opponent_team": {"team_name": "Rim Runners", "roster": []}})
    };
    let player = |id: i64, name: &str, slot: i64, points: f64| {
        json!({"player_id": id, "name": name, "team": "SAS", "lineup_slot_id": slot, "eligible_slot_ids": [4, 11, 12, 13],
               "has_game_today": true, "opponent": "LAL", "game_time_et": "19:30", "avg_points": points})
    };
    // Kornet starts at C with no game tonight.
    let mut idle = player(2, "Luke Kornet", 4, 14.0);
    idle["has_game_today"] = json!(false);
    let board = json!({"nba_date": "2026-12-22", "scoring_period_id": 60, "first_game_time_et": "19:00",
        "can_write": true, "roster_version": "v7",
        "slots": [{"slot_id": 4, "slot": "C", "count": 1}, {"slot_id": 12, "slot": "BE", "count": 2}],
        "players": [player(1, "Victor Wembanyama", 12, 52.0), idle]});
    let agent = json!({"player_id": 77, "name": "Free Agent", "team": "SAS", "valid_positions": ["C", "UT"],
        "game_days": [0, 1], "games_remaining": 2, "avg_points_last_n": 20.0, "avg_points_season": 20.0});
    let days = [day("2026-12-22", "today", "Tue", 0), day("2026-12-23", "future", "Wed", 1)];
    let ask = |op: Value, at: Option<usize>| {
        let body = json!({
            "week": {"week": {"matchup_period": 10, "days": days}, "boards": [board, null], "today_day": 0},
            "desk": {"now": "2026-12-22T12:00:00", "protected": [2],
                     "pickups": [{"id": 7, "add": {"id": 78, "name": "Coby White"}, "date": "2026-12-23"}]},
            "pool": [agent],
            "ask": {"team": "Paint Beasts", "day": at, "op": op, "tz": "America/Chicago"},
        });
        call(app(Some("t")), "POST", "/v1/terminal/plan", Some("t"), body)
    };

    // Wemby starts at C in place of Kornet, who has no game: the plan prints both moves, the write sends them.
    let (status, start) = ask(json!({"kind": "start", "p": 1}), None).await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let plan = &start["plan"];
    assert_eq!((&plan["kind"], &plan["day"], &plan["carries"]), (&json!("lineup"), &json!("Tue 12/22"), &json!("Wed")));
    assert_eq!(plan["moves"][0]["who"]["name"], "Victor Wembanyama");
    assert_eq!((&plan["moves"][0]["role"], &plan["moves"][0]["game"]), (&json!("start"), &json!("LAL 6:30P")));
    assert!(plan["gain"].as_f64().unwrap() > 0.0, "{plan}");
    assert_eq!(
        start["write"],
        json!({"kind": "lineup", "day": 0, "scoring_period_id": 60, "roster_version": "v7",
               "moves": [{"player_id": 1, "from_slot_id": 12, "to_slot_id": 4},
                         {"player_id": 2, "from_slot_id": 4, "to_slot_id": 12}]})
    );

    // The free agent into the open bench spot, made now; on Wednesday, a pickup scheduled for it.
    let (_, add) = ask(json!({"kind": "add", "fa": 77}), None).await;
    assert_eq!((&add["plan"]["timing"], &add["plan"]["games"]), (&json!("Made now, counts today"), &json!(2)));
    assert_eq!(
        add["write"],
        json!({"kind": "transact", "add": 77, "drop": null, "scoring_period_id": 60, "roster_version": "v7"})
    );
    let (_, later) = ask(json!({"kind": "add", "fa": 77}), Some(1)).await;
    assert_eq!((&later["plan"]["scheduled"], &later["plan"]["games"]), (&json!(true), &json!(1)));
    // Everybody starting on Wednesday plays then, so he joins the bench.
    let who = |plan: &Value| (plan["choice"].clone(), plan["over"]["who"]["name"].clone(), plan["benched"].clone());
    let scheduled = |start: bool| json!({"kind": "schedule", "add": 77, "drop": null, "day": 1, "scoring_period_id": 61, "start_over_idle": start, "claim_on_waivers": false});
    assert_eq!(who(&later["plan"]), (json!(false), json!(null), json!(true)));
    assert_eq!(later["write"], scheduled(false));

    // One worth more than Wemby, on a Wednesday without a game for Kornet: Kornet sits for him, unless the
    // add keeps to the bench.
    let mut idle_then = days.clone();
    idle_then[1]["your_team"]["roster"][1]["has_game"] = json!(false);
    let mut better = agent.clone();
    (better["avg_points_last_n"], better["avg_points_season"]) = (json!(60.0), json!(60.0));
    let add_on = |bench: bool| {
        let body = json!({
            "week": {"week": {"matchup_period": 10, "days": idle_then}, "boards": [board, null], "today_day": 0},
            "desk": {"now": "2026-12-22T12:00:00"},
            "pool": [better],
            "ask": {"team": "Paint Beasts", "day": 1, "op": {"kind": "add", "fa": 77, "bench": bench}},
        });
        call(app(Some("t")), "POST", "/v1/terminal/plan", Some("t"), body)
    };
    for bench in [false, true] {
        let (_, planned) = add_on(bench).await;
        assert_eq!(who(&planned["plan"]), (json!(true), json!("Luke Kornet"), json!(bench)));
        assert_eq!(planned["write"], scheduled(!bench));
    }

    // On waivers until Wednesday: claimed for it from today's prompt, and only in a league that doesn't bid.
    let mut held = agent.clone();
    (held["acquisition_status"], held["waivers_until"]) = (json!("waivers"), json!("2026-12-23"));
    let claim = |bids: bool| {
        let body = json!({
            "week": {"week": {"matchup_period": 10, "days": days}, "boards": [board, null], "today_day": 0},
            "desk": {"now": "2026-12-22T12:00:00", "adds": {"per": "matchup", "bids": bids}},
            "pool": [held],
            "ask": {"team": "Paint Beasts", "op": {"kind": "add", "fa": 77, "claim": true}},
        });
        call(app(Some("t")), "POST", "/v1/terminal/plan", Some("t"), body)
    };
    let (_, claimed) = claim(false).await;
    assert_eq!(claimed["plan"]["claim"], json!({"until": "Wed 12/23", "on": true}), "{claimed}");
    assert_eq!((&claimed["write"]["day"], &claimed["write"]["claim_on_waivers"]), (&json!(1), &json!(true)));
    let (_, bid) = claim(true).await;
    assert_eq!(bid["error"], "this league bids for players on waivers, which Court Vision can't do yet");

    // The best lineup: today's as the lineup editor filled it, and every day's left.
    let mut wednesday = board.clone();
    wednesday["nba_date"] = json!("2026-12-23");
    wednesday["scoring_period_id"] = json!(61);
    let auto = |week: bool| {
        let body = json!({
            "week": {"week": {"matchup_period": 10, "days": days}, "boards": [board, wednesday], "today_day": 0},
            "desk": {"now": "2026-12-22T12:00:00"},
            "ask": {"team": "Paint Beasts", "op": {"kind": "auto", "week": week}, "today": [[1, 4], [2, 12]]},
        });
        call(app(Some("t")), "POST", "/v1/terminal/plan", Some("t"), body)
    };
    let (_, tonight) = auto(false).await;
    assert_eq!(tonight["plan"]["day"], "Tue 12/22", "{tonight}");
    assert_eq!(tonight["write"]["moves"], start["write"]["moves"]);
    assert!(tonight["plan"].get("days").is_none(), "{tonight}");
    let (_, week) = auto(true).await;
    assert_eq!(week["plan"]["days"][0]["day"], "Tue 12/22", "{week}");
    assert_eq!(week["write"]["kind"], "lineups");
    assert_eq!(week["write"]["days"][0]["lineup"], json!([[1, 4], [2, 12]]));

    // Kornet is protected: the write is refused with the desk's own sentence.
    let (status, drop) = ask(json!({"kind": "drop", "p": 2}), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(drop["error"], "Luke Kornet is protected: unprotect him to drop him.");

    // A healthy player can't go to IR, and a pickup is called off by its id.
    let (_, ir) = ask(json!({"kind": "ir", "p": 1}), None).await;
    assert!(ir["error"].as_str().is_some_and(|e| e.contains("Victor Wembanyama")), "{ir}");
    let (_, cancel) = ask(json!({"kind": "cancel", "pickup": 7}), None).await;
    assert_eq!((&cancel["plan"]["kind"], &cancel["plan"]["day"]), (&json!("cancel"), &json!("Wed 12/23")));
    assert_eq!(cancel["write"], json!({"kind": "cancel", "pickup": 7}));

    // A day the week doesn't have is refused, and an op the terminal doesn't have isn't an ask.
    let (status, bad) = ask(json!({"kind": "bench", "p": 1}), Some(2)).await;
    assert_eq!((status, &bad["code"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("WEEK_BAD_ASK")));
    let (status, _) = ask(json!({"kind": "trade", "p": 1}), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
