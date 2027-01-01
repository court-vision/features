//! What the parity tests share: the cases the browser's own code answered, and how two answers differ.

#![allow(dead_code)] // each test file uses its own part of this

use std::collections::BTreeMap;
use std::io::Read;

use fantasy::lineup_rules::moves;
use fantasy::week::board::Staged;
use fantasy::week::facts::Facts;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn unzipped(fixture: &str) -> String {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).expect("fixture")).read_to_string(&mut text).expect("gzip");
    text
}

/// A fixture that is one thing.
pub fn one<T: DeserializeOwned>(fixture: &str) -> T {
    serde_json::from_str(&unzipped(fixture)).expect("the fixture")
}

/// The cases of a fixture, or of the plain JSON file `env` names instead.
pub fn cases<T: DeserializeOwned>(env: &str, fixture: &str) -> Vec<T> {
    let text = match std::env::var(env) {
        Ok(path) => std::fs::read_to_string(path).expect("the file of cases"),
        Err(_) => unzipped(fixture),
    };
    let cases: Vec<T> = serde_json::from_str(&text).expect("cases");
    assert!(!cases.is_empty());
    cases
}

/// Differences between what the desk answered and what the crate did: a missing key is null, and
/// numbers agree within 1e-9. A `-0.0` equals no number: the desk would show "-0.0".
pub fn diff(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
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
            if (a - b).abs() > 1e-9 || (b == 0.0 && b.is_sign_negative()) {
                out.push(format!("{path}: {a:?}, got {b:?}"));
            }
        }
        _ if want == got => {}
        _ => out.push(format!("{path}: {want}, got {got}")),
    }
}

/// The cases without a staged move to or from IR. The browser had one end where a later day had a lineup of its
/// own, and didn't know when ESPN takes one (`tests/desk.rs` has those). Most have to be left.
pub fn without_ir_moves<T>(cases: Vec<T>, week: impl Fn(&T) -> (&Facts, &BTreeMap<usize, Staged>)) -> Vec<T> {
    let recorded = cases.len();
    let of_ir = |case: &T| {
        let (facts, staged) = week(case);
        let boards = facts.boards.as_deref().unwrap_or_default();
        let mut days = staged.iter().filter_map(|(day, staged)| Some((boards.get(*day)?.as_ref()?, staged)));
        days.any(|(b, staged)| moves(b, staged).iter().any(|m| m.is_of_ir(b.sport)))
    };
    let kept: Vec<T> = cases.into_iter().filter(|c| !of_ir(c)).collect();
    assert!(kept.len() * 2 > recorded, "{} of {recorded} weeks left", kept.len());
    kept
}

/// The browser had a pickup wait for the game of the player it drops, which the server never did: it goes at
/// the first tip of the day before.
pub fn goes_at_the_tip(timing: Option<&mut Value>) {
    if let Some(Value::String(says)) = timing {
        if let Some((_, eve)) = says.split_once(", after ").and_then(|(_, game)| game.rsplit_once(" plays ")) {
            *says = format!("Made at {eve}'s first tip-off");
        }
    }
}

/// The browser never added up a category league's box scores, by day or by player.
pub fn no_added_up_box_scores(got: &mut Value) {
    let rows = ["/grid/you", "/grid/opp", "/grid/rows", "/matchup/week/you/players", "/matchup/week/opp/players"];
    for rows in rows {
        let rows = got.pointer_mut(rows).and_then(Value::as_array_mut).into_iter().flatten();
        for row in rows.filter_map(Value::as_object_mut) {
            ["line", "led"].iter().for_each(|key| drop(row.remove(*key)));
        }
    }
}

/// The browser had no choice of what a scheduled pickup does with a full lineup: takes those words out of what
/// an answer says of an add.
pub fn without_the_choice(added: Option<&mut Value>) {
    if let Some(added) = added.and_then(Value::as_object_mut) {
        added.retain(|k, _| !["choice", "benched", "over"].contains(&k.as_str()));
    }
}

/// The browser laid today's staged moves over the finished days too. With any staged, takes those days' seats out.
pub fn no_finished_seats_under_staged_moves(staged: bool, answer: &mut Value) {
    if !staged {
        return;
    }
    let days = answer.pointer("/grid/days").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, _) in days.iter().enumerate().filter(|(_, d)| d["kind"] == "past") {
        for seats in [format!("/grid/lineups/seats/{i}"), format!("/terminal/days/{i}/lineup")] {
            answer.pointer_mut(&seats).map(Value::take);
        }
    }
}

/// Fails with the first differences of the first cases that have any.
pub fn check(what: &str, answers: impl IntoIterator<Item = Vec<String>>) {
    let (mut all, mut failed) = (0, 0);
    for (i, out) in answers.into_iter().enumerate() {
        all += 1;
        if !out.is_empty() {
            failed += 1;
            if failed <= 3 {
                eprintln!("case {i}: {} differences", out.len());
                out.iter().take(12).for_each(|line| eprintln!("  {line}"));
            }
        }
    }
    assert_eq!(failed, 0, "{failed} of {all} {what} differ from the desk");
}

/// Two figures alike to the parity tolerance.
pub fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// The same JSON: numbers to the parity tolerance, everything else exactly.
pub fn same(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Number(a), Value::Number(b)) => close(a.as_f64().unwrap(), b.as_f64().unwrap()),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| same(x, y)))
        }
        _ => got == want,
    }
}
