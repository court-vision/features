//! Parity with the backend's Python for the standard boards: each `boards_*` fixture is a made-up
//! pool run through `DraftBoardService._fetch_inputs` and `services/valuation/daily.build` (or
//! `standard.standard_ranks` for the editor's), written with the request the data platform sends
//! for the same facts (`gen_boards.py`). The port gives the same boards: every player in the same
//! place, every number the same to the rounding the boards store.

use std::io::Read;

use fantasy::boards::{daily, standard, DailyRequest, Place, StandardRequest};
use flate2::read::GzDecoder;
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).expect("fixture")).read_to_string(&mut s).expect("gzip");
    serde_json::from_str(&s).expect("json")
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn same_place(got: &Place, want: &Value) -> bool {
    got.rank as u64 == want["rank"].as_u64().unwrap()
        && close(got.value, want["value"].as_f64().unwrap())
        && close(got.score, want["score"].as_f64().unwrap())
        && close(got.games, want["games"].as_f64().unwrap())
}

fn check_daily(name: &str, model: &str) {
    let case = load(name);
    let req: DailyRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let answer = daily(&req).expect("an answer");
    let want = &case["expected"];
    assert_eq!(answer.model, model);
    assert_eq!(answer.model, want["model"].as_str().unwrap());
    assert_eq!(answer.as_of.to_string(), want["as_of"].as_str().unwrap());
    assert_eq!(answer.in_season, want["in_season"].as_bool().unwrap());
    assert_eq!(answer.live_as_of.map(|d| d.to_string()), want["live_as_of"].as_str().map(str::to_string));
    let players = want["players"].as_array().unwrap();
    assert_eq!(answer.players.len(), players.len(), "{name}: pool size");
    let mut wrong = Vec::new();
    for (got, want) in answer.players.iter().zip(players) {
        let ok = got.player_id == want["player_id"].as_i64().unwrap()
            && got.line_source == want["line_source"].as_str().unwrap()
            && got.team.as_deref() == want["team"].as_str()
            && got.season_gp == want["season_gp"].as_i64()
            && same_place(&got.points, &want["points"])
            && same_place(&got.categories, &want["categories"]);
        if !ok {
            wrong.push(format!("got {got:?}\nwant {want}"));
        }
    }
    assert!(wrong.is_empty(), "{name}: {} of {} rows differ, first:\n{}", wrong.len(), players.len(), wrong[0]);
}

#[test]
fn live_boards() {
    check_daily("boards_live", "three-part-1");
}

#[test]
fn blend_boards() {
    check_daily("boards_blend", "season-blend-1");
}

#[test]
fn preseason_boards() {
    check_daily("boards_preseason", "projection-1");
}

#[test]
fn editor_ranks() {
    let case = load("boards_standard");
    let req: StandardRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let answer = standard(&req).expect("an answer");
    let want = &case["expected"];
    assert_eq!(answer.playoff_weight, 3.0);
    let weeks: Vec<i64> = want["playoff_weeks"].as_array().unwrap().iter().map(|w| w.as_i64().unwrap()).collect();
    assert_eq!(answer.playoff_weeks, weeks);
    let players = want["players"].as_array().unwrap();
    assert_eq!(answer.players.len(), players.len());
    let mut wrong = Vec::new();
    for (got, want) in answer.players.iter().zip(players) {
        let num = |k: &str| want[k].as_f64().unwrap();
        let ok = got.player_id == want["player_id"].as_i64().unwrap()
            && got.points_rank as u64 == want["points_rank"].as_u64().unwrap()
            && got.category_rank as u64 == want["category_rank"].as_u64().unwrap()
            && close(got.points_value, num("points_value"))
            && close(got.points_season, num("points_season"))
            && close(got.category_value, num("category_value"))
            && close(got.category_score, num("category_score"))
            && close(got.games, num("games"));
        if !ok {
            wrong.push(format!("got {got:?}\nwant {want}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} rows differ, first:\n{}", wrong.len(), players.len(), wrong[0]);
}
