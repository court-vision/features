//! Parity with the backend's Python for the day's lineup: `day_boards` holds 900 made-up boards
//! (random slot counts, eligibility, games, locks, statuses, verdicts, tied values, Dime's pins and
//! expected misses), each planned by `services/lineup_planner.py` and `services/steering.py` as the
//! backend's callers plan them (`gen_day.py`). With no weights every player keeps the value the
//! request sends, as Python did, so the port gives the same fill, IR actions and reaction: every
//! move, note, unfilled player and summary the same, with one departure: where Python's fill moved
//! a player in two chains (9 of the 900 boards), the port sends him once, from where he stood to
//! where he ends (`netted`), since ESPN's writer refuses a player in two moves.

use std::io::Read;

use fantasy::day::{answer, DayRequest};
use flate2::read::GzDecoder;
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).expect("fixture")).read_to_string(&mut s).expect("gzip");
    serde_json::from_str(&s).expect("json")
}

#[test]
fn every_board_plans_as_python_does() {
    let cases = load("day_boards");
    let cases = cases.as_array().expect("a list of boards");
    assert_eq!(cases.len(), 900);
    let mut wrong = Vec::new();
    for case in cases {
        let seed = &case["seed"];
        let req: DayRequest = serde_json::from_value(case["request"].clone()).expect("request");
        let got = serde_json::to_value(answer(&req, None).expect("an answer")).unwrap();
        let want = &case["expected"];
        for part in ["fill", "ir", "reaction"] {
            let mut w = want.get(part).cloned().unwrap_or(Value::Null);
            if part == "fill" && !w.is_null() {
                w = netted(w);
            }
            if got[part] != w {
                wrong.push(format!("seed {seed} {part}:\n  got  {}\n  want {}", got[part], w));
            }
        }
        // no weights: every player is worth what the request says, on the day and ahead
        for (v, p) in got["values"].as_array().unwrap().iter().zip(req.players.iter()) {
            assert_eq!(v["projected"], Value::Bool(false));
            assert_eq!(v["day"].as_f64().unwrap(), p.value);
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} boards differ:\n{}",
        wrong.len(),
        cases.len(),
        wrong[..wrong.len().min(5)].join("\n")
    );
}

/// Python's fill as one transaction: each player once, from his first move's slot to his last
/// move's, in the order he first moved; one who ends where he stood drops out. The role follows the
/// net move (from the bench: start; to it: bench; else shift) and the note the last move that had
/// one. The summary names the same starts and benches, so only its count of moves changes.
fn netted(mut fill: Value) -> Value {
    const BENCH: i64 = 12;
    let moves = fill["moves"].as_array().expect("moves").clone();
    let mut out: Vec<Value> = Vec::new();
    for m in moves {
        match out.iter_mut().find(|n| n["player_id"] == m["player_id"]) {
            Some(n) => {
                n["to_slot_id"] = m["to_slot_id"].clone();
                if !m["note"].is_null() {
                    n["note"] = m["note"].clone();
                }
            }
            None => out.push(m),
        }
    }
    out.retain(|m| m["from_slot_id"] != m["to_slot_id"]);
    for m in &mut out {
        let (from, to) = (m["from_slot_id"].as_i64().unwrap(), m["to_slot_id"].as_i64().unwrap());
        m["role"] = Value::from(if from == BENCH {
            "start"
        } else if to == BENCH {
            "bench"
        } else {
            "shift"
        });
    }
    let before = fill["moves"].as_array().unwrap().len();
    if out.len() != before {
        let summary = fill["summary"].as_str().unwrap().to_string();
        let rest = summary.strip_prefix(&format!("{before} move(s)")).expect("a summary that counts its moves");
        fill["summary"] = Value::from(format!("{} move(s){rest}", out.len()));
    }
    fill["moves"] = Value::from(out);
    fill
}
