//! The week (`fantasy::week::answer`) against the Week desk's own TypeScript (`sourceFromApi`,
//! `withVerdicts`, `buildWeekGrid`) on random weeks: every fact and what-if the desk can send.
//! `fixtures/week_parity.json.gz` holds the cases and the desk's answers; set `WEEK_PARITY` to a
//! plain JSON file of more cases to check those instead.

use std::io::Read;

use fantasy::week::{answer, WeekRequest};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    request: WeekRequest,
    expected: Value,
}

fn cases() -> Vec<Case> {
    let text = match std::env::var("WEEK_PARITY") {
        Ok(path) => std::fs::read_to_string(path).expect("WEEK_PARITY file"),
        Err(_) => {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/week_parity.json.gz");
            let mut text = String::new();
            flate2::read::GzDecoder::new(std::fs::File::open(path).expect("fixture"))
                .read_to_string(&mut text)
                .expect("gzip");
            text
        }
    };
    serde_json::from_str(&text).expect("cases")
}

/// Differences between what the desk answered and what the crate did: a missing key is null, and
/// numbers agree within 1e-9.
fn diff(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
    match (want, got) {
        (Value::Object(w), Value::Object(g)) => {
            let keys: std::collections::BTreeSet<&String> = w.keys().chain(g.keys()).collect();
            for k in keys {
                diff(&format!("{path}.{k}"), w.get(k).unwrap_or(&Value::Null), g.get(k).unwrap_or(&Value::Null), out);
            }
        }
        (Value::Array(w), Value::Array(g)) => {
            if w.len() != g.len() {
                out.push(format!("{path}: {} items, got {}", w.len(), g.len()));
                return;
            }
            for (i, (a, b)) in w.iter().zip(g).enumerate() {
                diff(&format!("{path}[{i}]"), a, b, out);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap_or(f64::NAN), b.as_f64().unwrap_or(f64::NAN));
            if (a - b).abs() > 1e-9 {
                out.push(format!("{path}: {a}, got {b}"));
            }
        }
        _ if want == got => {}
        _ => out.push(format!("{path}: {want}, got {got}")),
    }
}

#[test]
fn the_week_matches_the_desk() {
    let cases = cases();
    assert!(!cases.is_empty());
    let mut failed = 0;
    for (i, case) in cases.iter().enumerate() {
        let got = serde_json::to_value(answer(&case.request).expect("answer")).expect("json");
        let mut out = Vec::new();
        diff("", &case.expected, &got, &mut out);
        if !out.is_empty() {
            failed += 1;
            if failed <= 3 {
                eprintln!("case {i}: {} differences", out.len());
                for line in out.iter().take(12) {
                    eprintln!("  {line}");
                }
            }
        }
    }
    assert_eq!(failed, 0, "{failed} of {} weeks differ from the desk", cases.len());
}
