//! Parity with the backend's Python for the day's lineup: `day_boards` holds 900 made-up boards
//! (random slot counts, eligibility, games, locks, statuses, verdicts, tied values, Dime's pins and
//! expected misses), each planned by `services/lineup_planner.py` and `services/steering.py` as the
//! backend's callers plan them (`gen_day.py`). With no weights every player keeps the value the
//! request sends, as Python did, so the port gives the same fill, IR actions and reaction: every
//! move, note, unfilled player and summary the same.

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
            let w = want.get(part).cloned().unwrap_or(Value::Null);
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
