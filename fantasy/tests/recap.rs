//! Parity with the backend's Python for the draft recap: each `recap_*` fixture is a made-up
//! drafted room run through `DraftRecapService._build` (the ladder of `rank_pool`, then
//! `draft_recap.build_recap`), written with the request the backend sends for the same facts
//! (`gen_draft.py`). The port gives the same recap: every pick's value and place on both boards,
//! every seat's totals, grade and position, every standing.
//!
//! The fixtures are frozen. Step 5d deleted that Python (backend commit `fa0fdd3` is the last
//! that has it), so `gen_draft.py` runs only against a checkout of that commit and nothing makes
//! new cases: they pin these recaps as the Python built them. It priced a pick on the market
//! snapshot's rank and auction value even in season. The port prices it on the list it is sent as
//! `rank`, so a fixture is asked with its snapshot's (`on_the_snapshot`).

use fantasy::draft::Live;
use fantasy::recap::{recap, RecapRequest};
use serde_json::{json, Value};

mod answers;

use answers::{one, same};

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

/// The request with each player's rank on the list the Python priced the room on.
fn on_the_snapshot(request: &Value) -> Value {
    let mut request = request.clone();
    for person in request["board"]["people"].as_array_mut().expect("people") {
        person["rank"] = person["snapshot_rank"].clone();
    }
    request
}

/// Run one fixture; returns how many values were checked.
fn check(name: &str) -> usize {
    let case: Value = one(&format!("{name}.json.gz"));
    let req: RecapRequest = serde_json::from_value(on_the_snapshot(&case["request"])).expect("the request reads");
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
    let case: Value = one("recap_points.json.gz");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("value_over_slot"));
    // ESPN's pricing of the same picks is worked out beside it
    assert!(case["expected"]["data"].as_array().unwrap().iter().any(|p| !p["market_value_over_slot"].is_null()));
    assert!(check("recap_points") > 2_000);
}

#[test]
fn a_category_room_following_an_espn_draft_graded_on_espn_s_board() {
    let case: Value = one("recap_categories_espn.json.gz");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("market_value_over_slot"));
    // nine categories, every seat against every other
    assert_eq!(case["expected"]["standings"][0]["categories"].as_array().unwrap().len(), 9);
    assert_eq!(case["expected"]["standings"][0]["h2h"].as_array().unwrap().len(), 9);
    assert!(check("recap_categories_espn") > 1_500);
}

#[test]
fn an_auction_prices_each_pick_against_its_bid() {
    let case: Value = one("recap_auction.json.gz");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("market_value_over_bid"));
    assert!(case["expected"]["data"].as_array().unwrap().iter().all(|p| p["value_over_slot"].is_null()));
    assert!(check("recap_auction") > 1_400);
}

#[test]
fn a_roto_room_in_season_stands_on_the_live_projection() {
    let case: Value = one("recap_roto_live.json.gz");
    assert!(!case["live"].is_null());
    // four seats, eight categories each ranked into roto points
    let standings = case["expected"]["standings"].as_array().unwrap();
    assert_eq!(standings.len(), 4);
    assert_eq!(standings[0]["categories"].as_array().unwrap().len(), 8);
    assert!(check("recap_roto_live") > 500);
}

#[test]
fn an_auction_with_no_market_is_graded_on_our_value() {
    let case: Value = one("recap_no_market.json.gz");
    assert_eq!(case["expected"]["meta"]["graded_by"], json!("value"));
    assert!(case["expected"]["data"].as_array().unwrap().iter().all(|p| p["market_value"].is_null()));
    assert!(check("recap_no_market") > 700);
}

#[test]
fn a_room_with_no_pick_has_nothing_to_grade() {
    let case: Value = one("recap_empty.json.gz");
    assert!(case["expected"]["data"].as_array().unwrap().is_empty());
    assert!(check("recap_empty") >= 7);
}

#[test]
fn espns_side_of_a_pick_is_the_list_sent_as_his_rank_not_octobers() {
    // a room drafted in December: Wemby, fourth in October's snapshot, is first on the day's list, and
    // the riser taken after him is second there without the snapshot ever having carried him
    let line =
        |id: i64, pts: f64| json!({"player_id": id, "line": {"pts": pts}, "source": "projection", "projected_gp": 70});
    let body = json!({
        "board": {
            "season": "2026-27",
            "league": {"format": "points", "weights": [["pts", 1.0]], "default_weights": [["pts", 1.0]],
                       "league_size": 2, "roster_slots": [["UT", 1]]},
            "players": [line(1, 30.0), line(2, 25.0), line(3, 24.0)],
            "people": [
                {"player_id": 1, "in_market": true, "rank": 1, "snapshot_rank": 4, "adp": 4.2, "auction": 80.0},
                {"player_id": 2, "in_market": false, "rank": 2, "auction": 55.0},
                {"player_id": 3, "in_market": true, "snapshot_rank": 1, "adp": 1.1},
            ],
            "room": {},
        },
        "picks": [
            {"overall_pick": 1, "slot": 1, "player_id": 1},
            {"overall_pick": 2, "slot": 2, "player_id": 2},
            {"overall_pick": 3, "slot": 2, "player_id": 3},
        ],
        "grade_basis": "espn",
    });
    let answer = recap(&serde_json::from_value(body).unwrap(), None).expect("a recap");

    let espn: Vec<_> = answer.picks.iter().map(|p| (p.market_rank, p.market_value, p.market_value_over_slot)).collect();
    assert_eq!(
        espn,
        [
            (Some(1), Some(80.0), Some(0.0)),
            (Some(2), Some(55.0), Some(0.0)),
            // first in October and off the list by then: nothing of ESPN's to price him at
            (None, None, None),
        ]
    );
    assert_eq!(answer.graded_by, "market_value_over_slot");
    // ADP is shown as it was
    assert_eq!((answer.picks[0].adp, answer.picks[0].surplus_market), (Some(4.2), Some(3.2)));
}

#[test]
fn a_recap_the_backend_never_sends_is_refused() {
    let case: Value = one("recap_points.json.gz");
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
    let case: Value = one("recap_points.json.gz");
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
