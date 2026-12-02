//! Parity with the backend's Python trade finder: every case in `corpus/trade_find.jsonl.gz` is one
//! call to `services/league_moves.find_trades` (recorded by the backend's
//! `scripts/dump_optimizer_corpus.py`), and the port must answer it exactly as Python's search did:
//! the same trades and free-agent moves, every float the same to the last bit, every count equal
//! (the lineups valued included, so the search took the same path).
//!
//! It also times both: Python's time is recorded with each case.
//! `cargo test --release --test trade_corpus -- --nocapture` prints the totals; `TRADE_CORPUS=<file>`
//! replays another recording (one made from a backend branch, say).

use std::io::{BufRead, BufReader};
use std::time::Instant;

use flate2::read::GzDecoder;
use serde_json::{Number, Value};

use optimizer::trade_find::{check, find_trades, TradeRequest};

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/trade_find.jsonl.gz");

/// Two numbers are the same when integers are equal, floats are equal bit for bit (so `0.0` is not
/// `-0.0`), and an integer and a float only when the float is that integer exactly. Python and serde
/// both write a whole float as `12.0` and a count as `12`.
fn same(a: &Number, b: &Number) -> bool {
    let int = |n: &Number| n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from));
    let float = |n: &Number| n.as_f64().map(f64::to_bits);
    let exact = |i: i128, f: Option<u64>| f.is_some_and(|f| (i as f64).to_bits() == f && (i as f64) as i128 == i);
    match (int(a), int(b)) {
        (Some(x), Some(y)) => x == y,
        (None, None) => float(a).is_some() && float(a) == float(b),
        (Some(i), None) => exact(i, float(b)),
        (None, Some(i)) => exact(i, float(a)),
    }
}

/// The fields that differ, every number compared exactly (`same`).
fn differ(python: &Value, rust: &Value, path: &str, off: &mut Vec<String>) {
    match (python, rust) {
        (Value::Number(a), Value::Number(b)) => {
            if !same(a, b) {
                off.push(format!("{path}: python {a}, rust {b}"));
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differ(x, y, &format!("{path}[{i}]"), off);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, x) in a {
                differ(x, b.get(k).unwrap_or(&Value::Null), &format!("{path}.{k}"), off);
            }
        }
        (a, b) if a != b => off.push(format!("{path}: python {a}, rust {b}")),
        _ => {}
    }
}

#[test]
fn the_port_finds_every_recorded_search_s_trades_as_python_did() {
    let path = std::env::var("TRADE_CORPUS").unwrap_or_else(|_| CORPUS.to_string());
    let file = std::fs::File::open(path).expect("the corpus file");
    let (mut cases, mut trades, mut python_ms, mut rust_ms) = (0, 0, 0.0, 0.0);
    let mut failures = Vec::new();
    for line in BufReader::new(GzDecoder::new(file)).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let name = case["name"].as_str().unwrap().to_string();
        let req: TradeRequest = serde_json::from_value(case["request"].clone()).unwrap();
        cases += 1;
        if let (Err(e), None) = (check(&req), case["error"].as_str()) {
            failures.push(format!("{name}: the route refuses it ({}), Python answered", e.0));
            continue;
        }
        let started = Instant::now();
        let answer = find_trades(&req);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        match (answer, case["error"].as_str()) {
            (Err(e), Some(expected)) if e.0 == expected => {}
            (Err(e), expected) => failures.push(format!("{name}: refused ({}), Python said {expected:?}", e.0)),
            (Ok(_), Some(expected)) => failures.push(format!("{name}: answered where Python refused ({expected})")),
            (Ok(answer), None) => {
                rust_ms += ms;
                python_ms += case["python_ms"].as_f64().unwrap_or(0.0);
                trades += answer.trades.len();
                let mut off = Vec::new();
                differ(&case["expected"], &serde_json::to_value(&answer).unwrap(), "", &mut off);
                if !off.is_empty() {
                    off.truncate(6);
                    failures.push(format!(
                        "{name} ({}):\n  {}",
                        case["test"].as_str().unwrap_or("synthetic"),
                        off.join("\n  ")
                    ));
                }
            }
        }
    }
    eprintln!(
        "{cases} searches, {trades} trades kept: Python {python_ms:.0} ms in all, Rust {rust_ms:.0} ms ({:.1}x), {} differ",
        python_ms / rust_ms.max(1e-9),
        failures.len()
    );
    assert!(cases > 0, "the corpus is empty");
    assert!(failures.is_empty(), "{} of {cases} searches differ:\n{}", failures.len(), failures.join("\n"));
}
