//! Parity with the data platform's preseason projection: every league in
//! `preseason/leagues.json.gz` is a request as the data platform sends it and the answer its own
//! Python model gave (`preseason/gen.py` records them; the leagues are made up). The engine must
//! answer the same: every player, every stage, every figure the same float to the last bit.
//!
//! `cargo test --release --test preseason -- --nocapture` prints each league's count.

use std::io::Read;

use flate2::read::GzDecoder;
use serde_json::Value;

use engine::preseason::{answer, PreseasonRequest};

const LEAGUES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/preseason/leagues.json.gz");

fn leagues() -> Vec<Value> {
    let mut text = String::new();
    GzDecoder::new(std::fs::File::open(LEAGUES).unwrap()).read_to_string(&mut text).unwrap();
    let Value::Object(mut doc) = serde_json::from_str(&text).unwrap() else { panic!("the file is one object") };
    let Some(Value::Array(cases)) = doc.remove("cases") else { panic!("the file holds cases") };
    cases
}

/// Where two answers first differ, numbers compared bit for bit (a whole number and its float are
/// the same number: JSON has one kind).
fn first_difference(path: &str, ours: &Value, theirs: &Value) -> Option<String> {
    match (ours, theirs) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            (a.to_bits() != b.to_bits()).then(|| format!("{path}: {a:?} here, {b:?} in Python"))
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{path}: {} here, {} in Python", a.len(), b.len()));
            }
            a.iter().zip(b).enumerate().find_map(|(i, (a, b))| first_difference(&format!("{path}[{i}]"), a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() || a.keys().any(|key| !b.contains_key(key)) {
                let (a, b): (Vec<_>, Vec<_>) = (a.keys().collect(), b.keys().collect());
                return Some(format!("{path}: keys {a:?} here, {b:?} in Python"));
            }
            a.iter().find_map(|(key, value)| first_difference(&format!("{path}.{key}"), value, &b[key]))
        }
        (a, b) => (a != b).then(|| format!("{path}: {a} here, {b} in Python")),
    }
}

#[test]
fn every_league_is_answered_as_the_python_model_answered_it() {
    let cases = leagues();
    assert!(cases.len() >= 15, "the recorded leagues are all here");
    let mut projections = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap().to_string();
        let request: PreseasonRequest = serde_json::from_value(case["request"].clone())
            .unwrap_or_else(|e| panic!("{name}: the request does not read: {e}"));
        let ours = answer(&request).unwrap_or_else(|refused| panic!("{name}: refused: {}", refused.0));
        let players = ours.players.len();
        let ours = serde_json::to_value(&ours).unwrap();
        if let Some(difference) = first_difference("answer", &ours, &case["answer"]) {
            panic!("{name}: {difference}");
        }
        println!("{name}: {players} projected, {} skipped", ours["skipped"].as_array().unwrap().len());
        projections += players;
    }
    assert!(projections > 1_000, "the leagues project players: {projections}");
}
