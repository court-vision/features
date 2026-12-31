//! The week (`fantasy::week::answer`) against the Week desk's own TypeScript (`sourceFromApi`,
//! `withVerdicts`, `buildWeekGrid`) on random weeks: every fact and what-if the desk can send.
//! `fixtures/week_parity.json.gz` holds the cases and the desk's answers; set `WEEK_PARITY` to a
//! plain JSON file of more cases to check those instead.

mod answers;

use fantasy::week::{answer, WeekRequest};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    request: WeekRequest,
    expected: Value,
}

#[test]
fn the_week_matches_the_desk() {
    let cases: Vec<Case> = answers::cases("WEEK_PARITY", "week_parity.json.gz");
    answers::check(
        "weeks",
        cases.iter().map(|case| {
            let mut got = serde_json::to_value(answer(&case.request).expect("answer")).expect("json");
            answers::no_added_up_box_scores(&mut got);
            let mut out = Vec::new();
            answers::diff("", &case.expected, &got, &mut out);
            out
        }),
    );
}
