//! The league routes end to end: a small morning built by the engine, a two-team league priced
//! from it in process.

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
use engine::morning::{morning, tried, Notes, TriedNote};
use engine::service::Engine;
use engine::snapshot::{build, Inputs};
use optimizer::answer::WithBuild;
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

fn line(player_id: i64, team: &str, n: usize, day: NaiveDate, minutes: f64, pts: f64) -> BoxLine {
    // pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta
    let stats = [pts, 10.0, 3.0, 1.0, 3.0, 3.0, pts / 2.5, pts / 1.25, 2.0, 6.0, 4.0, 5.0];
    BoxLine { player_id, team: team.to_string(), game_id: format!("00226{n:05}"), game_date: day, minutes, stats }
}

/// A morning's tables: Wemby (1) and a teammate (2) on SAS, two on OKC (3, 4), and a SAS player with
/// only a preseason projection (5).
fn inputs() -> Inputs {
    let as_of = d("2026-12-06");
    let mut lines = Vec::new();
    for (n, (day, _, _)) in schedule().iter().take(4).enumerate() {
        lines.push(line(1, "SAS", n, *day, 34.0, 26.0));
        lines.push(line(2, "SAS", n, *day, 22.0, 9.0));
        lines.push(line(3, "OKC", n, *day, 33.0, 30.0));
        lines.push(line(4, "OKC", n, *day, 24.0, 11.0));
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
    Inputs {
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
    }
}

/// The engine with that morning built.
fn engine() -> Arc<Engine> {
    let (coefficients, inputs) = (bundled().unwrap(), inputs());
    let built = build(&inputs, &coefficients);
    let at = NaiveDateTime::new(inputs.as_of, NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    let state = State::new(7, at, &inputs, built, &coefficients, &schedule());
    let engine = Arc::new(Engine::new(Weights::bundled().unwrap()));
    engine.publish(state);
    engine
}

fn app(engine: Option<Arc<Engine>>) -> axum::Router {
    router(Config::new(Some("t".into()), 2, engine))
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

fn player(name: &str, espn_id: i64, player_id: Option<i64>, team: &str, slot: Option<&str>) -> Value {
    json!({"name": name, "espn_id": espn_id, "player_id": player_id, "team": team, "slots": ["UT", "BE"],
           "slot": slot})
}

/// Two teams, two weeks (one matchup each), today Dec 6 with the first matchup under way.
fn league() -> Value {
    let free = {
        let mut p = player("Free 6", 9006, None, "OKC", None);
        p["fallback"] = json!({"value": 12.0, "chance": 1.0});
        p
    };
    json!({
        "today": "2026-12-06",
        "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5, "stl": 3.0, "blk": 3.0, "tov": -1.0},
        "weeks": [{"number": 1, "start": "2026-11-30", "days": 7}, {"number": 2, "start": "2026-12-07", "days": 7}],
        "periods": {"1": [1], "2": [2]},
        "current_matchup": 1, "regular_season_matchups": 2, "playoff_teams": 0, "mine": 1,
        "roster_slots": {"UT": 1, "BE": 1},
        "standings": [
            {"league_team_id": 1, "team_name": "Team 1", "rank": 1, "wins": 0, "losses": 0, "ties": 0,
             "points_for": 0.0, "points_against": 0.0},
            {"league_team_id": 2, "team_name": "Team 2", "rank": 2, "wins": 0, "losses": 0, "ties": 0,
             "points_for": 0.0, "points_against": 0.0}
        ],
        "schedule": [
            {"matchup": 1, "home": 1, "away": 2, "home_score": 210.5, "away_score": 190.0},
            {"matchup": 2, "home": 2, "away": 1}
        ],
        "rosters": [
            {"league_team_id": 1, "team_name": "Team 1",
             "players": [player("Victor Wembanyama", 9001, Some(1), "SAS", Some("UT")),
                         player("Player 4", 9004, Some(4), "OKC", Some("BE"))]},
            {"league_team_id": 2, "team_name": "Team 2",
             "players": [player("Player 3", 9003, Some(3), "OKC", Some("UT")),
                         player("Player 2", 9002, Some(2), "SAS", Some("BE"))]}
        ],
        "free_agents": [player("Player 5", 9005, Some(5), "SAS", None), free],
        "seed": 7, "runs": 2000
    })
}

#[tokio::test]
async fn a_league_is_projected_from_the_engine_s_state() {
    let engine = engine();
    let (status, answer) = call(app(Some(engine.clone())), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["version"], json!(7));
    assert_eq!(answer["engine"]["as_of"], json!("2026-12-06"));
    assert!(answer["ms"].as_f64().is_some());
    assert_eq!(answer["simulations"], json!(2000));
    let teams = answer["teams"].as_array().unwrap();
    assert_eq!(teams.len(), 2);
    let mine = teams.iter().find(|t| t["league_team_id"] == json!(1)).unwrap();
    assert_eq!(mine["mine"], json!(true));
    assert_eq!(mine["players_projected"], json!(2));
    // matchup 1 under way: its score so far plus Dec 6 (SAS-OKC); matchup 2 three nights ahead
    let matchups = answer["matchups"].as_array().unwrap();
    assert_eq!(matchups.len(), 2);
    assert_eq!(matchups[0]["status"], json!("current"));
    assert!(matchups[0]["you"].as_f64().unwrap() > 210.5);
    // the same league on the same morning plays the same runs
    let (_, again) = call(app(Some(engine)), "/v1/league/projection", league()).await;
    assert_eq!(answer["teams"], again["teams"]);
}

#[tokio::test]
async fn values_price_every_player_over_the_window() {
    let body = json!({"league": league(), "window": {"key": "rest_of_season"}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/values", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        (answer["window"]["first_matchup"].clone(), answer["window"]["last_matchup"].clone()),
        (json!(1), json!(2))
    );
    let wemby = &answer["rostered"][0][0];
    // SAS plays Dec 6, 8, 10 and 12
    assert_eq!(wemby["team_games"], json!(4));
    assert_eq!(wemby["projected"], json!(true));
    let free = &answer["free_agents"][1];
    assert_eq!((free["projected"].clone(), free["per_game"].clone()), (json!(false), json!(12.0)));

    let over = json!({"league": league(), "window": {"key": "playoffs"}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/values", over).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["code"], json!("LEAGUE_VALUES_NO_PLAYOFFS"));
}

#[tokio::test]
async fn a_move_is_tested_or_refused_with_its_code() {
    let add = json!({"league": league(), "move": {"add": [9005], "drop": [9004]}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/move", add).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["move"]["add"][0]["name"], json!("Player 5"));
    assert!(answer["you"]["before"].is_object() && answer["you"]["after"].is_object());

    let not_mine = json!({"league": league(), "move": {"drop": [9003]}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/move", not_mine).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["code"], json!("LEAGUE_MOVE_NOT_YOURS"));
}

#[tokio::test]
async fn a_request_the_backend_never_sends_is_refused() {
    let mut bad = league();
    bad["weights"] = json!({"fpts": 1.0});
    let (status, answer) = call(app(Some(engine())), "/v1/league/projection", bad).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], json!("LEAGUE_BAD_REQUEST"));

    // a body that isn't the request at all: the same 400, in JSON, never axum's plain-text 422
    let (status, answer) = call(app(Some(engine())), "/v1/league/values", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], json!("LEAGUE_BAD_REQUEST"));
    assert!(answer["error"].as_str().unwrap().contains("league"), "{answer}");
}

/// Without an engine state: 503.
#[tokio::test]
async fn no_engine_no_answer() {
    let (status, answer) = call(app(None), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("DATABASE_URL"));
    let empty = Arc::new(Engine::new(Weights::bundled().unwrap()));
    let (status, answer) = call(app(Some(empty)), "/v1/league/values", json!({"league": league()})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("no state built yet"));
}

#[tokio::test]
async fn trades_are_found_on_the_engine_s_prices() {
    let body = json!({"league": league(), "window": {"key": "rest_of_season"}, "search": {"protected": [9001]}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/trades", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["as_of"], json!("2026-12-06"));
    // the move counts from tomorrow, through the end of matchup 2
    assert_eq!((answer["from_day"].clone(), answer["end"].clone()), (json!("2026-12-07"), json!("2026-12-13")));
    assert_eq!(answer["days"], json!(7));
    for t in answer["trades"].as_array().unwrap() {
        assert!(t["give"].as_array().unwrap().iter().all(|p| p["espn_id"] != json!(9001)), "{t}");
    }
    assert!(answer["tried"].as_u64().unwrap() > 0);

    // a body without a search searches as `"search": {}` does
    let bare = json!({"league": league(), "window": {"key": "rest_of_season"}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/trades", bare.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut empty = bare;
    empty["search"] = json!({});
    let (_, same) = call(app(Some(engine())), "/v1/league/trades", empty).await;
    assert_eq!((answer["trades"].clone(), answer["valued"].clone()), (same["trades"].clone(), same["valued"].clone()));

    let partner = json!({"league": league(), "window": {"key": "rest_of_season"}, "search": {"partner": 1}});
    let (status, answer) = call(app(Some(engine())), "/v1/league/trades", partner).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["code"], json!("LEAGUE_MOVE_BAD_PARTNER"));
}

fn line_body() -> Value {
    let days: Vec<String> = (7..=13).map(|n| format!("2026-12-{n:02}")).collect();
    json!({
        "league": league(),
        "line": {
            "matchups": [{"days": days, "adds": 1}],
            "slot_counts": [[11, 1]],
            "rehold_after": 2,
            "players": [{"espn_id": 9001, "eligible": [11]}, {"espn_id": 9004, "eligible": [11], "protected": true}],
            "free_agents": [{"espn_id": 9005, "eligible": [11]}, {"espn_id": 9006, "eligible": [11]}]
        }
    })
}

#[tokio::test]
async fn the_streaming_line_is_worked_out_on_the_engine_s_prices() {
    let (status, answer) = call(app(Some(engine())), "/v1/league/line", line_body()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["version"], json!(7));
    let matchups = answer["matchups"].as_array().unwrap();
    assert_eq!(matchups.len(), 1);
    assert_eq!(matchups[0]["days"], json!(7));
    // your players as the engine prices them, in the roster's order
    let players = answer["players"].as_array().unwrap();
    assert_eq!(players.len(), 2);
    assert_eq!((players[0]["espn_id"].clone(), players[0]["nba_team"].clone()), (json!(9001), json!("SAS")));
    assert!(players[0]["per_game"].as_f64().unwrap() > 0.0);
    assert!(answer["solves"].as_u64().is_some());

    // the line's players must be the roster's, one for one
    let mut off = line_body();
    off["line"]["players"][1]["espn_id"] = json!(9003);
    let (status, answer) = call(app(Some(engine())), "/v1/league/line", off).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["code"], json!("LEAGUE_BAD_REQUEST"));

    let (status, _) = call(app(None), "/v1/league/line", line_body()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn a_league_s_line_asked_twice_is_solved_once() {
    let config = Config::new(Some("t".into()), 2, Some(engine()));
    let ask = |body: Value| call(router(config.clone()), "/v1/league/line", body);
    let (_, first) = ask(line_body()).await;
    // the league is priced again, to the same numbers, and the matchup is known
    let (_, again) = ask(line_body()).await;
    assert_eq!((&again["matchups"], &again["players"]), (&first["matchups"], &first["players"]));
    assert_eq!(config.lines.kept(), 1);

    // a player let go of his protection is another question
    let mut open = line_body();
    open["line"]["players"][1]["protected"] = json!(false);
    let (status, _) = ask(open).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(config.lines.kept(), 2);
}

/// A board for Dec 6 (SAS and OKC play): the PG slot held by a player with no game, Wemby and his
/// teammate on the bench, each with the stored average the backend would send (the teammate's far
/// higher, as a stale average can be).
fn day_board(day: &str) -> Value {
    let p = |id: i64, nba: Option<i64>, name: &str, slot: i64, game: bool, value: f64| {
        json!({"player_id": id, "nba_id": nba, "name": name, "slot_id": slot, "eligible_slot_ids": [0, 12, 13],
               "has_game": game, "value": value, "game_note": if game { Some("vs OKC") } else { None }})
    };
    json!({
        "day": day,
        "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5, "stl": 3.0, "blk": 3.0, "tov": -1.0},
        "rules": {"active": (0..12).collect::<Vec<i64>>(), "bench": 12, "ir": 13, "untouchable": [14, 15],
                  "out": ["OUT", "O", "IL", "IL+", "SUSPENSION", "INJURY_RESERVE"],
                  "ir_statuses": ["OUT", "O", "IL", "IL+", "INJURY_RESERVE"], "doubtful": ["DOUBTFUL"]},
        "slot_counts": {"0": 1, "12": 3, "13": 1},
        "players": [p(9007, None, "No Game", 0, false, 5.0), p(9001, Some(1), "Victor Wembanyama", 12, true, 1.0),
                    p(9002, Some(2), "Player 2", 12, true, 50.0)],
        "fill": {"statuses": "espn"}
    })
}

#[tokio::test]
async fn the_day_s_fill_is_ordered_by_the_engine_s_prices() {
    let (status, body) = call(app(Some(engine())), "/v1/day/plan", day_board("2026-12-06")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"]["version"], 7);
    // Wemby is worth more tonight than his teammate on the engine's prices, whatever the stored averages say
    let moves = body["fill"]["moves"].as_array().unwrap();
    assert_eq!(moves[0]["player_id"], 9001);
    assert_eq!(moves[0]["role"], "start");
    let values = body["values"].as_array().unwrap();
    let wemby = values.iter().find(|v| v["player_id"] == 9001).unwrap();
    let teammate = values.iter().find(|v| v["player_id"] == 9002).unwrap();
    let unpriced = values.iter().find(|v| v["player_id"] == 9007).unwrap();
    assert_eq!(wemby["projected"], true);
    assert!(wemby["day"].as_f64().unwrap() > teammate["day"].as_f64().unwrap());
    assert!(wemby["ahead"].as_f64().unwrap() > 0.0);
    assert_eq!(unpriced["projected"], false);
    assert_eq!(unpriced["day"], 5.0);

    // a day with no game for anyone: each is worth his price per game ahead
    let (_, body) = call(app(Some(engine())), "/v1/day/plan", day_board("2026-12-07")).await;
    let wemby = body["values"].as_array().unwrap().iter().find(|v| v["player_id"] == 9001).unwrap().clone();
    assert_eq!(wemby["day"], wemby["ahead"]);
}

#[tokio::test]
async fn without_an_engine_the_day_is_planned_on_the_backend_s_values() {
    let (status, body) = call(app(None), "/v1/day/plan", day_board("2026-12-06")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"], Value::Null);
    assert_eq!(body["fill"]["moves"][0]["player_id"], 9002);
    assert!(body["values"].as_array().unwrap().iter().all(|v| v["projected"] == false));
}

#[tokio::test]
async fn a_board_the_backend_never_sends_is_refused() {
    let mut board = day_board("2026-12-06");
    board["players"][1]["player_id"] = json!(9002);
    let (status, body) = call(app(Some(engine())), "/v1/day/plan", board).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "DAY_BAD_REQUEST");
    let (status, body) = call(app(None), "/v1/day/plan", json!({"day": "2026-12-06"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "DAY_BAD_REQUEST");
}

fn stream_list(mode: &str, target: Option<i64>, swap: Value) -> Value {
    json!({
        "mode": mode, "start": "2026-12-06", "today": "2026-12-06",
        "on_day": if target == Some(2) { "2026-12-08" } else { "2026-12-06" }, "target_day": target,
        "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5},
        "players": [
            {"espn_id": 9007, "nba_id": null, "game_days": [0, 2], "value": 5.0, "free_agent": true},
            {"espn_id": 9001, "nba_id": 1, "game_days": [0, 2, 4, 6], "value": 1.0, "free_agent": true},
        ],
        "swap": swap,
    })
}

#[tokio::test]
async fn the_streamer_list_is_ordered_by_the_engine_s_prices() {
    let (status, body) = call(app(Some(engine())), "/v1/streamers/rank", stream_list("week", None, Value::Null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"]["version"], 7);
    assert_eq!(body["priced"], 1);
    // Wemby's four games on the engine's prices beat two at a stored 5.0, whatever his own average says
    let wemby = &body["players"][0];
    assert_eq!(wemby["espn_id"], 9001);
    assert_eq!(wemby["projected"], true);
    let values: Vec<f64> = wemby["live_values"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!(values.len(), 4);
    assert!((values.iter().sum::<f64>() - wemby["live_week"].as_f64().unwrap()).abs() < 0.011);
    assert_eq!(body["players"][1]["score"], 10.0);
    assert_eq!(body["swap"], Value::Null);

    // a day's list with a seat open: the pickup is the one expected to score the most tonight
    let seat = json!({"open_seat": true, "drops": [], "roster": [], "limits": {}, "held": {}, "ratio": 0.85,
                      "evidence": true, "min_games": 3});
    let (status, body) = call(app(Some(engine())), "/v1/streamers/rank", stream_list("daily", Some(0), seat)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["swap"]["pickup"], 9001);
    assert_eq!(body["swap"]["drop"], Value::Null);
}

#[tokio::test]
async fn without_an_engine_the_list_counts_the_stored_averages() {
    let (status, body) = call(app(None), "/v1/streamers/rank", stream_list("week", None, Value::Null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"], Value::Null);
    assert_eq!(body["priced"], 0);
    assert_eq!(body["players"][0]["espn_id"], 9007);
    let (status, body) = call(app(None), "/v1/streamers/rank", stream_list("daily", None, Value::Null)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "STREAM_BAD_REQUEST");
}

#[tokio::test]
async fn a_board_s_season_prices_come_from_the_engine() {
    let ask = json!({"today": "2026-12-06", "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5}, "players": [1, 424242]});
    let (status, body) = call(app(Some(engine())), "/v1/players/season", ask.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"]["version"], 7);
    assert_eq!((body["priced"].clone(), body["players"][0]["nba_id"].clone()), (json!(1), json!(1)));
    assert!(body["players"][0]["per_game"].as_f64().unwrap() > 0.0);
    assert_eq!(body["players"][1], json!({"nba_id": 424242, "per_game": null})); // one the engine doesn't carry

    // asked with days, each priced player's nights come too: one a day, null on a night his team is off
    let mut days = ask.clone();
    days["days"] = json!(["2026-12-06", "2026-12-07", "2026-12-08"]);
    let (status, body) = call(app(Some(engine())), "/v1/players/season", days).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let nights = body["players"][0]["nights"].as_array().expect("his nights");
    assert_eq!(nights.len(), 3);
    assert!(nights.iter().any(|n| n.as_f64().is_some_and(|v| v > 0.0)), "{body}");
    assert_eq!(body["players"][1], json!({"nba_id": 424242, "per_game": null}));

    // without an engine nobody is priced; one asked twice is refused
    let (status, body) = call(app(None), "/v1/players/season", ask).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["engine"].clone(), body["priced"].clone()), (Value::Null, json!(0)));
    let twice = json!({"today": "2026-12-06", "weights": {"pts": 1.0}, "players": [1, 1]});
    let (status, body) = call(app(None), "/v1/players/season", twice).await;
    assert_eq!((status, body["code"].clone()), (StatusCode::BAD_REQUEST, json!("STREAM_BAD_REQUEST")));
}

fn what_if() -> Value {
    let p = |id: i64, value: f64, days: &[i64]| json!({"player_id": id, "name": format!("P{id}"), "value": value, "game_days": days});
    json!({
        "start": "2026-12-06", "today": "2026-12-06", "last_day": 6,
        "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5},
        "current": [0.0, 0.0],
        "you": [p(1, 20.0, &[0, 2, 4, 6]), p(424242, 6.0, &[0, 2])],
        "opponent": [p(3, 25.0, &[0, 2, 4, 6])],
        "adds": [p(2, 5.0, &[2, 4, 6])],
        "moves": [{"day": 2, "add": 2, "drop": 424242}],
    })
}

#[tokio::test]
async fn a_what_if_is_priced_on_the_engine() {
    let (status, body) = call(app(Some(engine())), "/v1/matchup/whatif", what_if()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["engine"]["version"], 7);
    assert_eq!((body["priced"].clone(), body["players"].clone()), (json!(3), json!(4)));
    let m = &body["moves"][0];
    assert_eq!(
        (m["add_games"].clone(), m["drop_games"].clone(), m["drop_points"].clone()),
        (json!(3), json!(1), json!(6.0))
    );
    assert!(m["add_points"].as_f64().unwrap() > 0.0);
    // Wemby and the opponent's star at the engine's prices, not their stored 20 and 25
    assert_ne!(body["you"]["before"], json!(92.0));
    assert_ne!(body["opponent"], json!(100.0));
    for k in ["before", "after"] {
        let c = body["win_chance"][k].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&c));
    }

    // without an engine every player counts his stored average, as the backend does
    let (status, body) = call(app(None), "/v1/matchup/whatif", what_if()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["engine"].clone(), body["priced"].clone()), (Value::Null, json!(0)));
    assert_eq!(body["you"], json!({"before": 92.0, "after": 101.0}));
    assert_eq!(body["opponent"], json!(100.0));

    let mut bad = what_if();
    bad["moves"][0]["drop"] = json!(3);
    let (status, body) = call(app(None), "/v1/matchup/whatif", bad).await;
    assert_eq!((status, body["code"].clone()), (StatusCode::BAD_REQUEST, json!("MATCHUP_BAD_REQUEST")));
}

/// The morning's two routes read Postgres, so their answers are built here as the routes build them.
#[test]
fn a_morning_built_to_order_is_what_the_contract_says() {
    let (inputs, coefficients) = (inputs(), bundled().unwrap());
    let asked = json!({"season": "2026-27", "as_of": "2026-12-06", "notes": ["hand", "analyst"], "reading": true});
    let answer = morning(&inputs, &coefficients, &[Notes::Hand, Notes::Analyst], true);
    assert_eq!(answer.builds.hand.as_ref().unwrap().rows.len(), 5);
    let answer = json!(WithBuild { answer, read_ms: 30.0, build_ms: 200.0 });
    held::to_the_contract("/v1/morning", &asked, &answer);

    let note = json!({"written": "2026-12-06T07:00:00", "review_date": "2026-12-20", "minutes": 24.0});
    let asked = json!({"season": "2026-27", "as_of": "2026-12-06", "player_id": 1, "note": note});
    let note: TriedNote = serde_json::from_value(note).unwrap();
    // 4242 is nobody the model projects
    for (player_id, projected) in [(1, true), (4242, false)] {
        let answer = tried(&inputs, &coefficients, player_id, Some(&note));
        assert_eq!(answer.after.is_some(), projected);
        let answer = json!(WithBuild { answer, read_ms: 30.0, build_ms: 200.0 });
        held::to_the_contract("/v1/morning/try", &asked, &answer);
    }
}

/// The engine's own question: Wemby's nights as lines, then as values with the minutes he is owed,
/// and somebody the engine doesn't know.
#[tokio::test]
async fn nights_are_priced_as_lines_or_as_values() {
    let nights = json!({"players": [1, 4242], "start": "2026-12-06", "end": "2026-12-12"});
    let (status, answer) = call(app(Some(engine())), "/v1/lines", nights.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let wemby = &answer["players"][0];
    assert_eq!(wemby["nights"].as_array().unwrap().len(), 4);
    assert!(wemby["nights"][0]["line"].is_object() && wemby["nights"][0].get("value").is_none());
    assert!(answer["players"][1]["absent"].is_string());

    let mut valued = nights;
    valued["weights"] = json!({"pts": 1.0, "blk": 3.0});
    valued["owed"] = json!(true);
    let (status, answer) = call(app(Some(engine())), "/v1/lines", valued).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let night = &answer["players"][0]["nights"][0];
    assert!(night["value"].is_number() && night["owed"].is_array() && night.get("line").is_none());
}
