//! Parity with the backend's Python for the draft recap: each `recap_*` fixture is a made-up
//! drafted room run through `DraftRecapService._build` (the ladder of `rank_pool`, then
//! `draft_recap.build_recap`), written with the request the backend sends for the same facts
//! (`gen_draft.py`). The port gives the same recap: every pick's value and place on both boards,
//! every seat's totals, grade and position, every standing.
//!
//! The fixtures are frozen. Step 5d deleted that Python (backend commit `fa0fdd3` is the last
//! that has it), so `gen_draft.py` runs only against a checkout of that commit and nothing makes
//! new cases: they pin these recaps as the Python built them.

use std::io::Read;

use fantasy::draft::Live;
use fantasy::recap::{recap, RecapRequest};
use flate2::read::GzDecoder;
use serde_json::{json, Value};

fn load(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).expect("fixture")).read_to_string(&mut s).expect("gzip");
    serde_json::from_str(&s).expect("json")
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// The same JSON: numbers to the parity tolerance, everything else exactly.
fn same(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Number(a), Value::Number(b)) => close(a.as_f64().unwrap(), b.as_f64().unwrap()),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| same(x, y)))
        }
        _ => got == want,
    }
}

/// What the answer says of a pick, under the names the recap's rows carry.
const PICK_FIELDS: [&str; 14] = [
    "overall_pick",
    "player_id",
    "team",
    "value",
    "cv_rank",
    "market_rank",
    "adp",
    "surplus_cv",
    "surplus_market",
    "value_over_slot",
    "market_value",
    "surplus_espn",
    "market_value_over_slot",
    "market_value_over_bid",
];

/// Run one fixture; returns how many values were checked.
fn check(name: &str) -> usize {
    let case = load(name);
    let req: RecapRequest = serde_json::from_value(case["request"].clone()).expect("the request reads");
    let live: Option<Live> = serde_json::from_value(case["live"].clone()).expect("the live rows read");
    let answer = recap(&req, live.as_ref()).unwrap_or_else(|e| panic!("{name}: refused: {}", e.message));
    let got = serde_json::to_value(&answer).unwrap();
    let want = &case["expected"];

    let mut checked = 0usize;
    let mut wrong: Vec<String> = Vec::new();
    let mut see = |what: String, got: &Value, want: &Value| {
        checked += 1;
        if !same(got, want) {
            wrong.push(format!("{what}: got {got}, want {want}"));
        }
    };

    let (picks, rows) = (got["picks"].as_array().unwrap(), want["data"].as_array().unwrap());
    see("picks".into(), &json!(picks.len()), &json!(rows.len()));
    for (pick, row) in picks.iter().zip(rows) {
        for field in PICK_FIELDS {
            see(format!("pick {} {field}", row["overall_pick"]), &pick[field], &row[field]);
        }
    }
    let (seats, want_seats) = (got["seats"].as_array().unwrap(), want["seats"].as_array().unwrap());
    see("seats".into(), &json!(seats.len()), &json!(want_seats.len()));
    for (seat, want_seat) in seats.iter().zip(want_seats) {
        for (field, value) in want_seat.as_object().unwrap() {
            see(format!("seat {} {field}", want_seat["slot"]), &seat[field], value);
        }
    }
    let (standings, want_standings) = (got["standings"].as_array().unwrap(), want["standings"].as_array().unwrap());
    see("standings".into(), &json!(standings.len()), &json!(want_standings.len()));
    for (standing, want_standing) in standings.iter().zip(want_standings) {
        for (field, value) in want_standing.as_object().unwrap() {
            see(format!("standing {} {field}", want_standing["slot"]), &standing[field], value);
        }
    }
    for field in ["graded_by", "unscored", "unattributed"] {
        see(format!("meta {field}"), &got[field], &want["meta"][field]);
    }
    // the request grades on the board the Python did
    see("grade basis".into(), &case["request"]["grade_basis"], &want["meta"]["grade_basis"]);

    assert!(
        wrong.is_empty(),
        "{name}: {} of {checked} checks differ, first:\n{}",
        wrong.len(),
        wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
    );
    checked
}

#[test]
fn a_finished_points_draft_graded_on_our_board() {
    let case = load("recap_points");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("value_over_slot"));
    // ESPN's pricing of the same picks is worked out beside it
    assert!(case["expected"]["data"].as_array().unwrap().iter().any(|p| !p["market_value_over_slot"].is_null()));
    assert!(check("recap_points") > 2_000);
}

#[test]
fn a_category_room_following_an_espn_draft_graded_on_espn_s_board() {
    let case = load("recap_categories_espn");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("market_value_over_slot"));
    // nine categories, every seat against every other
    assert_eq!(case["expected"]["standings"][0]["categories"].as_array().unwrap().len(), 9);
    assert_eq!(case["expected"]["standings"][0]["h2h"].as_array().unwrap().len(), 9);
    assert!(check("recap_categories_espn") > 1_500);
}

#[test]
fn an_auction_prices_each_pick_against_its_bid() {
    let case = load("recap_auction");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("market_value_over_bid"));
    assert!(case["expected"]["data"].as_array().unwrap().iter().all(|p| p["value_over_slot"].is_null()));
    assert!(check("recap_auction") > 1_400);
}

#[test]
fn a_roto_room_in_season_stands_on_the_live_projection() {
    let case = load("recap_roto_live");
    assert!(!case["live"].is_null());
    // four seats, eight categories each ranked into roto points
    let standings = case["expected"]["standings"].as_array().unwrap();
    assert_eq!(standings.len(), 4);
    assert_eq!(standings[0]["categories"].as_array().unwrap().len(), 8);
    assert!(check("recap_roto_live") > 500);
}

#[test]
fn an_auction_with_no_market_is_graded_on_our_value() {
    let case = load("recap_no_market");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("value"));
    assert!(case["expected"]["data"].as_array().unwrap().iter().all(|p| p["market_value"].is_null()));
    assert!(check("recap_no_market") > 700);
}

#[test]
fn a_room_with_no_pick_has_nothing_to_grade() {
    let case = load("recap_empty");
    assert!(case["expected"]["data"].as_array().unwrap().is_empty());
    assert!(check("recap_empty") >= 7);
}

#[test]
fn a_recap_the_backend_never_sends_is_refused() {
    let case = load("recap_points");
    let mut body = case["request"].clone();
    body["grade_basis"] = json!("vibes");
    let req: RecapRequest = serde_json::from_value(body).unwrap();
    assert_eq!(recap(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");

    let mut body = case["request"].clone();
    body["board"]["league"]["format"] = json!("auction");
    let req: RecapRequest = serde_json::from_value(body).unwrap();
    assert_eq!(recap(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");

    // a draft is a snake or an auction
    let mut body = case["request"].clone();
    body["draft_type"] = json!("vibes");
    let req: RecapRequest = serde_json::from_value(body).unwrap();
    assert_eq!(recap(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");
}

#[test]
fn a_recap_seats_no_more_than_a_league_holds() {
    // every pick in a seat of its own: the standings would compare each seat with every other
    let case = load("recap_points");
    let seats = |n: i64| {
        let mut body = case["request"].clone();
        body["picks"] = (1..=n).map(|k| json!({"overall_pick": k, "slot": k, "player_id": null})).collect();
        serde_json::from_value::<RecapRequest>(body).unwrap()
    };
    assert!(recap(&seats(64), None).is_ok());
    let refused = recap(&seats(65), None).unwrap_err();
    assert_eq!(refused.code, "DRAFT_BAD_REQUEST");
    assert!(refused.message.contains("seats"), "{}", refused.message);
}
