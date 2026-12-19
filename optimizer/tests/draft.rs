//! The Draft lab's board route end to end: a small room valued from its request alone before
//! opening night, and priced from a morning the engine built in process once the season is on.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use http_body_util::BodyExt;
use indexmap::IndexMap;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use engine::coefficients::bundled;
use engine::contract::State;
use engine::model::{BoxLine, Prior};
use engine::service::Engine;
use engine::snapshot::{build, Inputs};
use optimizer::server::{router, Config};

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
    };
    let built = build(&inputs, &coefficients);
    let at = NaiveDateTime::new(as_of, NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    let state = State::new(7, at, &inputs, built, &coefficients, &schedule());
    let engine = Arc::new(Engine::new(coefficients));
    engine.publish(state);
    engine
}

fn app(engine: Option<Arc<Engine>>) -> axum::Router {
    router(Config { token: Some("t".into()), permits: Arc::new(Semaphore::new(2)), engine })
}

async fn call(app: axum::Router, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method("POST").uri("/v1/draft/board").header("content-type", "application/json");
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let res = app.oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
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
