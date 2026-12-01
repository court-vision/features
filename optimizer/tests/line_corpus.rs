//! Parity with the backend's Python streaming line: every case in `corpus/stream_line.jsonl.gz` is
//! one call to `services/streaming_line.matchup_line` (recorded by the backend's
//! `scripts/dump_optimizer_corpus.py`) as a window of one matchup, and the port must answer it the
//! same way, as the backend's `services/optimizer_client.compare_line` reads it: every rounded number
//! equal, the pickups' games close.
//!
//! Run it on the release build (HiGHS's debug build is slow): `cargo test --release --test line_corpus`.

use std::io::{BufRead, BufReader};
use std::time::Instant;

use flate2::read::GzDecoder;
use serde_json::Value;

use optimizer::stream_line::{check, matchup_line, LineRequest};

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/stream_line.jsonl.gz");
const CLOSE: f64 = 1e-6;

fn close(a: &Value, b: &Value) -> bool {
    let (x, y) = (a.as_f64().unwrap(), b.as_f64().unwrap());
    (x - y).abs() <= CLOSE * x.abs().max(1.0)
}

/// `optimizer_client.compare_line`, on the two lines as JSON.
fn compare(python: &Value, rust: &Value) -> Vec<&'static str> {
    let mut off: Vec<&'static str> = ["days", "adds", "base", "lanes", "worth_running", "line", "line_low", "streamed"]
        .into_iter()
        .filter(|k| python[k] != rust[k])
        .collect();
    off.extend(["games", "low_games"].into_iter().filter(|k| !close(&python[k], &rust[k])));
    if python["worth"] != rust["worth"] {
        off.push("worth");
    }
    off
}

#[test]
fn the_port_answers_every_recorded_line_as_python_did() {
    let file = std::fs::File::open(CORPUS).expect("the corpus file");
    let (mut cases, mut lines, mut lanes) = (0, 0, 0);
    let mut failures = Vec::new();
    let started = Instant::now();
    for line in BufReader::new(GzDecoder::new(file)).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let name = case["name"].as_str().unwrap().to_string();
        let req: LineRequest = serde_json::from_value(case["request"].clone()).unwrap();
        cases += 1;
        // the route refuses nothing Python answered
        if let (Err(e), None) = (check(&req), case["error"].as_str()) {
            failures.push(format!("{name}: the route refuses it ({}), Python answered", e.0));
            continue;
        }
        match (matchup_line(&req, 0), case["error"].as_str()) {
            (Err(e), Some(expected)) if e.0 == expected => {}
            (Err(e), expected) => failures.push(format!("{name}: refused ({}), Python said {expected:?}", e.0)),
            (Ok(_), Some(expected)) => failures.push(format!("{name}: answered where Python refused ({expected})")),
            (Ok(answer), None) => {
                let rust = serde_json::to_value(&answer).unwrap();
                lines += usize::from(!rust["line"].is_null());
                lanes += answer.lanes.len();
                let off = compare(&case["expected"], &rust);
                if !off.is_empty() {
                    failures.push(format!(
                        "{name} ({}): {off:?} differ\n  python {}\n  rust   {}",
                        case["test"].as_str().unwrap_or("synthetic"),
                        off.iter().map(|k| format!("{k}={}", case["expected"][k])).collect::<Vec<_>>().join(" "),
                        off.iter().map(|k| format!("{k}={}", rust[k])).collect::<Vec<_>>().join(" "),
                    ));
                }
            }
        }
    }
    eprintln!(
        "{cases} lines in {:.1} s: {} with a line, {lanes} lane counts, {} differ",
        started.elapsed().as_secs_f64(),
        lines,
        failures.len()
    );
    assert!(cases > 0, "the corpus is empty");
    assert!(failures.is_empty(), "{} of {cases} lines differ:\n{}", failures.len(), failures.join("\n"));
}
