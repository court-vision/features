//! Parity with the backend's Python streaming line: every case in `corpus/stream_line.jsonl.gz` is
//! one call to `services/streaming_line.matchup_line` (recorded by the backend's
//! `scripts/dump_optimizer_corpus.py`) as a window of one matchup. With HiGHS alone the port must answer
//! it the same way, as the backend's `services/optimizer_client.compare_line` reads it: every rounded
//! number equal, the pickups' games close. With our own solver first, as the service runs it, every
//! lane must come to the same; the line is an average over the players a plan picks up, so it can
//! differ where several plans are level.
//!
//! Run it on the release build (HiGHS's debug build is slow): `cargo test --release --test line_corpus`.

use std::io::{BufRead, BufReader};
use std::time::Instant;

use flate2::read::GzDecoder;
use serde_json::Value;

use optimizer::stream_line::{check, matchup_line_by, start, AfterLanes, LineRequest, Stage};
use optimizer::stream_plan::{plan_streams_by, PlanRequest, Solvers, UNIT};

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/stream_line.jsonl.gz");
const CLOSE: f64 = 1e-6;

fn close(a: &Value, b: &Value) -> bool {
    let (x, y) = (a.as_f64().unwrap(), b.as_f64().unwrap());
    (x - y).abs() <= CLOSE * x.abs().max(1.0)
}

/// The same lanes. A plan is judged on every value rounded to a hundredth, so two level plans can be some
/// thousandths of a point apart, and a total or a gain can round to the next tenth.
fn same_lanes(python: &Value, rust: &Value) -> bool {
    let (python, rust) = (python.as_array().unwrap(), rust.as_array().unwrap());
    let same = |a: &Value, b: &Value| {
        let tenth = |k: &str| (a[k].as_f64().unwrap() - b[k].as_f64().unwrap()).abs() < 0.11;
        tenth("total") && tenth("gain") && ["lane", "holder", "adds", "optimal"].iter().all(|k| a[k] == b[k])
    };
    python.len() == rust.len() && python.iter().zip(rust).all(|(a, b)| same(a, b))
}

/// `optimizer_client.compare_line`, on the two lines as JSON: what differs of what every best plan
/// comes to, then of what depends on the players this one picked.
fn compare(python: &Value, rust: &Value) -> (Vec<&'static str>, Vec<&'static str>) {
    let differ = |keys: &[&'static str]| keys.iter().copied().filter(|k| python[k] != rust[k]).collect::<Vec<_>>();
    let mut level = differ(&["days", "adds", "base", "worth_running", "worth"]);
    if !same_lanes(&python["lanes"], &rust["lanes"]) {
        level.push("lanes");
    }
    let mut picks = differ(&["lanes", "line", "line_low", "streamed"]);
    picks.extend(["games", "low_games"].into_iter().filter(|k| !close(&python[k], &rust[k])));
    (level, picks)
}

/// Whether the plan behind the bottom of the band, which no lane shows, is as good as HiGHS's.
fn level_bottom(req: &LineRequest) -> bool {
    let plan = |job: &PlanRequest, solvers| plan_streams_by(job, solvers).unwrap();
    let Stage::Lanes(job) = start(req, 0) else { return true };
    let lanes = job.requests.iter().map(|job| plan(job, Solvers::OursThenHighs)).collect();
    let AfterLanes::Low(low) = job.after_lanes(req, lanes) else { return true };
    let (ours, highs) = (plan(&low.request, Solvers::OursThenHighs), plan(&low.request, Solvers::Highs));
    ours.optimal == highs.optimal && ours.adds == highs.adds && (ours.value - highs.value).abs() < UNIT
}

#[test]
fn highs_answers_every_recorded_line_as_python_did() {
    let others = replay(Solvers::Highs);
    assert!(others.is_empty(), "{} lines differ:\n{}", others.len(), others.join("\n"));
}

#[test]
fn every_recorded_lane_comes_to_what_python_said() {
    replay(Solvers::OursThenHighs);
}

/// Answers every recorded call. Returns the lines whose lanes all come to the same but whose plans
/// picked other players; fails on any other difference.
fn replay(solvers: Solvers) -> Vec<String> {
    let file = std::fs::File::open(CORPUS).expect("the corpus file");
    let (mut cases, mut lines, mut lanes) = (0, 0, 0);
    let (mut failures, mut others) = (Vec::new(), Vec::new());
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
        match (matchup_line_by(&req, 0, solvers), case["error"].as_str()) {
            (Err(e), Some(expected)) if e.0 == expected => {}
            (Err(e), expected) => failures.push(format!("{name}: refused ({}), Python said {expected:?}", e.0)),
            (Ok(_), Some(expected)) => failures.push(format!("{name}: answered where Python refused ({expected})")),
            (Ok(answer), None) => {
                let rust = serde_json::to_value(&answer).unwrap();
                lines += usize::from(!rust["line"].is_null());
                lanes += answer.lanes.len();
                let (mut level, picks) = compare(&case["expected"], &rust);
                if !picks.is_empty() && !level_bottom(&req) {
                    level.push("line_low");
                }
                let list = if level.is_empty() { &mut others } else { &mut failures };
                let off = [level, picks].concat();
                if !off.is_empty() {
                    list.push(format!(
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
        "{solvers:?}: {cases} lines in {:.1} s: {lines} with a line, {lanes} lane counts, {} differ, {} on other players",
        started.elapsed().as_secs_f64(),
        failures.len(),
        others.len()
    );
    assert!(cases > 0, "the corpus is empty");
    assert!(failures.is_empty(), "{} of {cases} lines differ:\n{}", failures.len(), failures.join("\n"));
    others
}
