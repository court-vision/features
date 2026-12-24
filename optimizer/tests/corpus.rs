//! Parity with the backend's Python stream planner: every case in `corpus/stream_plan.jsonl.gz` is
//! one call the Python planner answered (recorded by the backend's
//! `scripts/dump_optimizer_corpus.py`), and both solvers are held to it. A refused input must be
//! refused with the same message.
//!
//! HiGHS alone must come back "same" as the backend's `services/optimizer_client.compare` reads it: the
//! same holders every day and the same values. Both sides run the same solver on the same rows, so a
//! "tie" (other holders, level on what this test can see) fails too, listed apart from the mismatches.
//!
//! Our own solver, with HiGHS behind it as the service runs them, must come back as good: level on
//! points, adds and adds today, and proven best. When several plans are, it may pick another.
//!
//! Run it on the release build (HiGHS's debug build is slow): `cargo test --release --test corpus`.

use std::io::{BufRead, BufReader};
use std::time::Instant;

use flate2::read::GzDecoder;
use serde_json::Value;

use optimizer::stream_plan::{plan_streams_by, PlanRequest, Solvers, UNIT};

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/stream_plan.jsonl.gz");
const CLOSE: f64 = 1e-6;

fn floats(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect()
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= CLOSE * x.abs().max(1.0))
}

fn today(p: &Value) -> usize {
    p["switches"].as_array().unwrap().iter().filter(|s| s["day"].as_i64() == Some(0)).count()
}

fn runs(p: &Value) -> Vec<Vec<(i64, i64, i64)>> {
    p["stretches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|spot| {
            spot.as_array()
                .unwrap()
                .iter()
                .map(|r| (r["player_id"].as_i64().unwrap(), r["start"].as_i64().unwrap(), r["end"].as_i64().unwrap()))
                .collect()
        })
        .collect()
}

/// Every stretch's value, spot by spot.
fn worth(p: &Value) -> Vec<f64> {
    p["stretches"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|spot| spot.as_array().unwrap().iter().map(|r| r["value"].as_f64().unwrap()))
        .collect()
}

/// `optimizer_client.compare`, on the two plans as JSON.
fn compare(python: &Value, rust: &Value) -> (&'static str, Vec<&'static str>) {
    let pv = python["value"].as_f64().unwrap();
    let rv = rust["value"].as_f64().unwrap();
    let mut level = Vec::new();
    if (pv - rv).abs() >= UNIT / 2.0 {
        level.push("value");
    }
    if python["adds"] != rust["adds"] {
        level.push("adds");
    }
    if today(python) != today(rust) {
        level.push("switches_today");
    }
    if python["optimal"] != rust["optimal"] {
        level.push("optimal");
    }
    if python["considered"] != rust["considered"] {
        level.push("considered");
    }
    if !level.is_empty() {
        return ("mismatch", level);
    }
    if python["spots"] != rust["spots"] {
        return ("tie", vec!["spots"]);
    }
    let mut off = Vec::new();
    for k in ["day_values", "hold_values"] {
        if !close(&floats(&python[k]), &floats(&rust[k])) {
            off.push(k);
        }
    }
    for k in ["value", "hold_value"] {
        if !close(&[python[k].as_f64().unwrap()], &[rust[k].as_f64().unwrap()]) {
            off.push(k);
        }
    }
    let (pm, rm) = (python["marginals"].as_array().unwrap(), rust["marginals"].as_array().unwrap());
    if pm.len() != rm.len() || pm.iter().zip(rm).any(|(a, b)| !close(&floats(a), &floats(b))) {
        off.push("marginals");
    }
    if runs(python) != runs(rust) || !close(&worth(python), &worth(rust)) {
        off.push("stretches");
    }
    if python["switches"] != rust["switches"] {
        off.push("switches");
    }
    if off.is_empty() {
        ("same", off)
    } else {
        ("mismatch", off)
    }
}

/// How the solvers' answers to every recorded call compare with Python's.
#[derive(Default)]
struct Replay {
    cases: usize,
    ties: Vec<String>,
    failures: Vec<String>,
}

fn replay(solvers: Solvers) -> Replay {
    let file = std::fs::File::open(CORPUS).expect("the corpus file");
    let mut out = Replay::default();
    let started = Instant::now();
    for line in BufReader::new(GzDecoder::new(file)).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let name = case["name"].as_str().unwrap().to_string();
        let req: PlanRequest = serde_json::from_value(case["request"].clone()).unwrap();
        out.cases += 1;
        match (plan_streams_by(&req, solvers), case["error"].as_str()) {
            (Err(e), Some(expected)) => {
                if e.0 != expected {
                    out.failures.push(format!("{name}: refused with {:?}, Python said {:?}", e.0, expected));
                }
            }
            (Err(e), None) => out.failures.push(format!("{name}: refused ({}) where Python planned", e.0)),
            (Ok(_), Some(expected)) => {
                out.failures.push(format!("{name}: planned where Python refused ({expected})"));
            }
            (Ok(plan), None) => {
                let rust = serde_json::to_value(&plan).unwrap();
                match compare(&case["expected"], &rust) {
                    ("same", _) => {}
                    ("tie", _) => out.ties.push(name),
                    (_, fields) => out.failures.push(format!(
                        "{name} ({}): {fields:?} differ; python value {} adds {}, rust value {} adds {}",
                        case["test"].as_str().unwrap_or("synthetic"),
                        case["expected"]["value"],
                        case["expected"]["adds"],
                        rust["value"],
                        rust["adds"],
                    )),
                }
            }
        }
    }
    eprintln!(
        "{solvers:?}: {} cases in {:.1} s: {} same, {} ties, {} mismatches",
        out.cases,
        started.elapsed().as_secs_f64(),
        out.cases - out.ties.len() - out.failures.len(),
        out.ties.len(),
        out.failures.len()
    );
    assert!(out.cases > 0, "the corpus is empty");
    let failures = &out.failures;
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), out.cases, failures.join("\n"));
    out
}

#[test]
fn highs_answers_every_recorded_call_as_python_did() {
    let Replay { cases, ties, .. } = replay(Solvers::Highs);
    // both sides run the same solver on the same rows, so even a tie is a difference
    assert!(ties.is_empty(), "{} of {cases} cases picked other holders: {ties:?}", ties.len());
}

#[test]
fn every_recorded_call_is_answered_as_well_as_python_did() {
    replay(Solvers::OursThenHighs);
}
