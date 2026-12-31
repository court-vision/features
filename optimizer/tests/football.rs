//! A football league over HTTP: the same routes, priced on football's own state.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::NaiveDate;
use football::service::{Model, Pricing};
use football::state::{Built, Player, Week};
use football::stats::{Position, N, REC, REC_YDS, RUSH_ATT, RUSH_YDS};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use optimizer::server::{router, Config};

mod held;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// Weeks 5 and 6: SF plays in both, KC has its bye in the second.
fn built() -> Built {
    let (five, six) = (day("2026-10-06"), day("2026-10-13"));
    let nights: BTreeMap<String, Vec<NaiveDate>> =
        [("SF".to_string(), vec![five, six]), ("KC".to_string(), vec![five])].into();
    let player = |name: &str, position, team: &str, yards: f64, catches: f64, chance: f64| {
        let mut line = [0.0; N];
        (line[RUSH_YDS], line[RUSH_ATT]) = (yards, yards / 4.0);
        (line[REC], line[REC_YDS]) = (catches, 10.0 * catches);
        let weeks = nights[team].iter().map(|day| Week { day: *day, line, chance }).collect();
        Player { name: name.into(), position, team: team.into(), weeks, usual: line }
    };
    let players = HashMap::from([
        (1, player("Back 1", Position::Rb, "SF", 100.0, 4.0, 1.0)),
        (2, player("Receiver 2", Position::Wr, "KC", 0.0, 7.0, 1.0)),
        (3, player("Back 3", Position::Rb, "KC", 60.0, 2.0, 1.0)),
        (4, player("End 4", Position::Te, "SF", 0.0, 5.0, 1.0)),
        (5, player("Receiver 5", Position::Wr, "SF", 0.0, 6.0, 0.7)),
    ]);
    Built { season: 2026, as_of: five, nights, players }
}

fn app(built: Option<Built>) -> axum::Router {
    let pricing = Pricing::new(Model::bundled().unwrap(), "postgres://nowhere".into());
    built.into_iter().for_each(|b| {
        pricing.put(b);
    });
    let mut config = Config::new(Some("t".into()), 2, None);
    config.football = Some(Arc::new(pricing));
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

fn player(name: &str, id: i64, team: &str, slots: &[&str], slot: Option<&str>) -> Value {
    json!({"name": name, "espn_id": id, "player_id": id, "team": team, "slots": slots, "slot": slot})
}

fn league() -> Value {
    let (rb, wr, te) = (["RB", "FLEX", "BE"], ["WR", "FLEX", "BE"], ["TE", "FLEX", "BE"]);
    let standing = |id: i64| {
        json!({"league_team_id": id, "team_name": format!("Team {id}"), "rank": id, "wins": 0, "losses": 0,
               "ties": 0, "points_for": 0.0, "points_against": 0.0})
    };
    json!({
        "sport": "nfl", "today": "2026-10-06",
        "weights": {"rush_yds": 0.1, "rec_yds": 0.1, "rec": 1.0},
        "position_weights": {"TE": {"rec": 1.5}},
        "weeks": [{"number": 1, "start": "2026-10-06", "days": 1}, {"number": 2, "start": "2026-10-13", "days": 1}],
        "periods": {"1": [1], "2": [2]},
        "current_matchup": 1, "regular_season_matchups": 2, "playoff_teams": 0, "mine": 1,
        "roster_slots": {"RB": 1, "FLEX": 1, "BE": 1},
        "standings": [standing(1), standing(2)],
        "schedule": [{"matchup": 1, "home": 1, "away": 2}, {"matchup": 2, "home": 2, "away": 1}],
        "rosters": [
            {"league_team_id": 1, "team_name": "Team 1",
             "players": [player("Back 1", 1, "SF", &rb, Some("RB")), player("Receiver 2", 2, "KC", &wr, Some("FLEX"))]},
            {"league_team_id": 2, "team_name": "Team 2",
             "players": [player("Back 3", 3, "KC", &rb, Some("RB")), player("End 4", 4, "SF", &te, Some("FLEX"))]}
        ],
        "free_agents": [player("Receiver 5", 5, "SF", &wr, None)],
        "seed": 7, "runs": 2000
    })
}

#[tokio::test]
async fn a_football_league_is_projected_from_footballs_state() {
    let (status, answer) = call(app(Some(built())), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["engine"]["as_of"], json!("2026-10-06"));
    let of = |matchup: usize, side: &str| answer["matchups"][matchup][side].as_f64().unwrap();
    // week 5: a back of 100 yards and 4 catches for 40 (18), a receiver of 7 for 70 (14); against 10 and, at a
    // tight end's own 1.5 a catch, 12.5
    assert!(
        (of(0, "you") - 32.0).abs() < 1.5 && (of(0, "opponent_score") - 22.5).abs() < 1.5,
        "{}",
        answer["matchups"]
    );
    // week 6: KC's bye leaves each side one of the two
    assert!(
        (of(1, "you") - 18.0).abs() < 1.5 && (of(1, "opponent_score") - 12.5).abs() < 1.5,
        "{}",
        answer["matchups"]
    );
}

#[tokio::test]
async fn a_free_agent_is_worth_his_weeks_and_his_chance() {
    let body = json!({"league": league(), "window": {"key": "rest_of_season"}});
    let (status, answer) = call(app(Some(built())), "/v1/league/values", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let free = &answer["free_agents"][0];
    assert_eq!((free["projected"].clone(), free["team_games"].clone()), (json!(true), json!(2)));
    assert!((free["per_game"].as_f64().unwrap() - 12.0).abs() < 1e-6, "{free}");
}

#[tokio::test]
async fn without_a_state_it_says_why_and_a_rerun_says_the_tables_cant_be_read() {
    let (status, answer) = call(app(None), "/v1/league/projection", league()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(answer["error"].as_str().unwrap().contains("football has no prices"), "{answer}");
    let (status, _) = call(app(None), "/v1/rerun", json!({"sport": "nfl"})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // a service with no database has nothing to build again
    let off = router(Config::new(Some("t".into()), 2, None));
    let (status, answer) = call(off, "/v1/rerun", json!({"sport": "nfl"})).await;
    assert_eq!((status, answer["skipped"].clone()), (StatusCode::OK, json!("engine off")));
}

#[tokio::test]
async fn a_week_long_lineup_has_no_streaming_line() {
    let line = json!({"matchups": [], "slot_counts": [[2, 1]], "rehold_after": 2, "players": [], "free_agents": []});
    let body = json!({"league": league(), "line": line});
    let (status, answer) = call(app(Some(built())), "/v1/league/line", body).await;
    assert_eq!((status, answer["code"].clone()), (StatusCode::BAD_REQUEST, json!("LEAGUE_BAD_REQUEST")), "{answer}");
}
