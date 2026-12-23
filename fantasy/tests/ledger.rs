//! Parity with the backend's Python for the move ledger's scoring: each `ledger_*` fixture is a
//! made-up league (players, box scores, 90 moves) scored by `services/move_ledger.score_window`
//! with `resolve_scoring`, written with the request the data platform sends for the same facts
//! (`gen_ledger.py`). The port gives the same windows: every key, every count, every total the
//! same (exactly, apart from the last bit of a float).

use std::collections::BTreeSet;

use fantasy::ledger::{score, LedgerRequest};
use serde_json::Value;

mod answers;

use answers::one;

/// The same JSON: the same keys (a key missing on one side is a difference, even beside a null),
/// numbers equal to 1e-9 relative (Python's `0` and Rust's `0.0` alike).
fn same(got: &Value, want: &Value, path: &str, wrong: &mut Vec<String>) {
    match (got, want) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if (a - b).abs() > 1e-9 * a.abs().max(b.abs()).max(1.0) {
                wrong.push(format!("{path}: got {a}, want {b}"));
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for k in keys {
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => same(x, y, &format!("{path}.{k}"), wrong),
                    (Some(_), None) => wrong.push(format!("{path}.{k}: got a key the answer doesn't have")),
                    (None, _) => wrong.push(format!("{path}.{k}: missing")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                same(x, y, &format!("{path}[{i}]"), wrong);
            }
        }
        _ if got == want => {}
        _ => wrong.push(format!("{path}: got {got}, want {want}")),
    }
}

fn check(name: &str) {
    let case: Value = one(&format!("{name}.json.gz"));
    let req: LedgerRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let answer = serde_json::to_value(score(&req).expect("an answer")).unwrap();
    let want = case["expected"].as_array().unwrap();
    let got = answer["moves"].as_array().unwrap();
    assert_eq!(got.len(), want.len(), "{name}: one answer per move");
    let mut wrong = Vec::new();
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        same(g, w, &format!("move {i}"), &mut wrong);
    }
    assert!(
        wrong.is_empty(),
        "{name}: {} values differ, first: {}",
        wrong.len(),
        wrong[..wrong.len().min(5)].join("\n")
    );
}

#[test]
fn a_missing_key_differs_even_beside_a_null() {
    let mut wrong = Vec::new();
    same(&serde_json::json!({"net": null}), &serde_json::json!({}), "w", &mut wrong);
    same(&serde_json::json!({}), &serde_json::json!({"net": 1.0}), "w", &mut wrong);
    same(&serde_json::json!({"net": 0}), &serde_json::json!({"net": 0.0}), "w", &mut wrong);
    assert_eq!(wrong.len(), 2, "{wrong:?}");
}

#[test]
fn points_league_windows() {
    check("ledger_points");
}

#[test]
fn category_league_windows() {
    check("ledger_categories");
}
