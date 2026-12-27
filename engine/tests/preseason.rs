//! The preseason projection and the yearly fit of its numbers, on made-up leagues: each request in
//! `preseason/leagues.json.gz` is answered as recorded, and the totals in `preseason/fit.json.gz` give
//! the recorded numbers, every figure the same float to the last bit.
//!
//! Both were first recorded from the Python model these were ported from, before it was deleted.
//! `cargo test --release --test preseason -- --nocapture` prints each league's count. After a change
//! that is meant to move the answers, `cargo test --release --test preseason record -- --ignored
//! --nocapture` writes them down again and says which moved.

mod common;

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;

use common::first_difference;
use engine::fit::preseason::{fit, text, Fitted};
use engine::preseason::{answer, CoefficientsDoc, HistoryRow, PreseasonRequest};

const LEAGUES: &str = "preseason/leagues.json.gz";
const FIT: &str = "preseason/fit.json.gz";

fn file(name: &str) -> Value {
    serde_json::from_str(&common::read(name)).unwrap()
}

fn answered(case: &Value) -> Value {
    let request = PreseasonRequest::deserialize(&case["request"]).expect("the request reads");
    serde_json::to_value(answer(&request).unwrap_or_else(|refused| panic!("refused: {}", refused.0))).unwrap()
}

#[test]
fn every_league_is_answered_as_recorded() {
    let doc = file(LEAGUES);
    let cases = doc["cases"].as_array().unwrap();
    assert!(cases.len() >= 15, "the recorded leagues are all here");
    let mut projections = 0;
    for case in cases {
        let name = &case["name"];
        let ours = answered(case);
        if let Some(difference) = first_difference("answer", &ours, &case["answer"]) {
            panic!("{name}: {difference}");
        }
        let count = |part: &str| ours[part].as_array().unwrap().len();
        println!("{name}: {} projected, {} skipped", count("players"), count("skipped"));
        projections += count("players");
    }
    assert!(projections > 1_000, "the leagues project players: {projections}");
}

// ---- the yearly fit -------------------------------------------------------------------------------

/// The made-up totals, the file in use beside them, and what a stat is worth in the scores.
fn league() -> (Vec<HistoryRow>, CoefficientsDoc, BTreeMap<String, f64>) {
    let doc = file(FIT);
    let read = |key: &str| doc[key].clone();
    (
        serde_json::from_value(read("history")).unwrap(),
        serde_json::from_value(read("coefficients")).unwrap(),
        serde_json::from_value(read("points")).unwrap(),
    )
}

fn now() -> DateTime<Utc> {
    "2026-06-20T10:00:00Z".parse().unwrap()
}

/// The parts of the file that are fitted.
fn numbers(fitted: &Fitted) -> Value {
    let mut all = serde_json::to_value(fitted).unwrap();
    let parts = ["gp_beta", "backtest", "curve"].map(|part| (part.to_string(), all[part].take()));
    Value::Object(parts.into_iter().collect())
}

#[test]
fn the_fit_finds_the_recorded_numbers() {
    let (history, held, points) = league();
    let ours = fit(&history, &held, &points, now()).unwrap();
    if let Some(difference) = first_difference("fitted", &numbers(&ours), &file(FIT)["fitted"]) {
        panic!("{difference}");
    }
    // the model does better on the seasons it did not see than last season's line as it was
    let (model, line) = (ours.backtest.model, ours.backtest.last_season_line);
    assert!(model.fpts_pg_mae < line.fpts_pg_mae && model.games_mae < line.games_mae);
    assert!(model.points_rho_top200 > line.points_rho_top200);
}

#[test]
fn the_file_it_writes_is_one_the_projection_reads() {
    let (history, held, points) = league();
    let written = text(&fit(&history, &held, &points, now()).unwrap()).unwrap();
    assert!(written
        .starts_with("{\n \"version\": \"cv-2026-27-2026-06-20\",\n \"fitted_at\": \"2026-06-20T10:00:00+00:00\""));
    assert!(written.ends_with("}\n"));

    // what was chosen is as it was, and a league is answered on what was fitted; a request carries the
    // file less what it says of the fit
    let mut carried: Value = serde_json::from_str(&written).unwrap();
    for said in ["fitted_at", "fitted_on", "backtest"] {
        assert!(carried.as_object_mut().unwrap().remove(said).is_some(), "{said}");
    }
    let doc: CoefficientsDoc = serde_json::from_value(carried).unwrap();
    assert_eq!((&doc.weights, doc.reg_minutes, doc.reg_games), (&held.weights, held.reg_minutes, held.reg_games));
    assert_eq!((doc.gp_mean, doc.gp_shrink), (held.gp_mean, held.gp_shrink));
    assert_eq!((doc.espn_weight, doc.rookie_gp_mean), (held.espn_weight, held.rookie_gp_mean));
    let mut request: PreseasonRequest = serde_json::from_value(file(LEAGUES)["cases"][0]["request"].clone()).unwrap();
    request.coefficients = doc;
    let found = answer(&request).unwrap_or_else(|refused| panic!("refused: {}", refused.0));
    assert_eq!(found.version, "cv-2026-27-2026-06-20");
    assert!(!found.players.is_empty());
}

#[test]
fn a_fit_refuses_totals_it_cannot_score() {
    let (history, held, points) = league();
    let refused = |rows: &[HistoryRow]| fit(rows, &held, &points, now()).unwrap_err();
    assert_eq!(refused(&[]), "no season's totals are stored");
    let seven: Vec<HistoryRow> = history.iter().filter(|row| row.season >= 2019).cloned().collect();
    assert_eq!(refused(&seven), "7 seasons' totals, and a fit with its scores takes 4 and 4");
    let mut twice = history.clone();
    twice.push(history[0].clone());
    assert_eq!(refused(&twice), "two rows for player 900000 in 2014-15");
}

/// Not a check: writes today's answers in the place of the recorded ones, after a change that is meant
/// to move them.
#[test]
#[ignore = "writes preseason/leagues.json.gz and preseason/fit.json.gz"]
fn record() {
    let mut leagues = file(LEAGUES);
    let mut moved = 0;
    for case in leagues["cases"].as_array_mut().unwrap() {
        let ours = answered(case);
        if let Some(difference) = first_difference("answer", &ours, &case["answer"]) {
            println!("{}: {difference}", case["name"]);
            case["answer"] = ours;
            moved += 1;
        }
    }
    if moved > 0 {
        common::write(LEAGUES, &leagues.to_string());
    }

    let (history, held, points) = league();
    let ours = numbers(&fit(&history, &held, &points, now()).unwrap());
    let mut doc = file(FIT);
    if let Some(difference) = first_difference("fitted", &ours, &doc["fitted"]) {
        println!("the fit: {difference}");
        doc["fitted"] = ours;
        common::write(FIT, &doc.to_string());
    }
}
