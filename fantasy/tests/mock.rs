//! Parity with the backend's Python for the mock seats: each `mock_*` fixture is a made-up room
//! advanced by `services.draft_mock_service.simulate` over the pool the service read (the market's
//! queue, or our own board with no market snapshot), written with the request the backend sends
//! for the same advance (`gen_draft.py`). The port makes the same picks, one for one, and stops
//! where the Python stopped. The draw is the Python's own (`mock::draw`), so a room drafted
//! before this module replays.
//!
//! The fixtures are frozen. Step 5d deleted that Python (backend commit `fa0fdd3` is the last
//! that has it), so `gen_draft.py` runs only against a checkout of that commit and nothing makes
//! new cases: they pin these picks as the Python made them.

use std::collections::BTreeSet;
use std::io::Read;

use fantasy::draft::Live;
use fantasy::mock::{simulate, MockAnswer, MockRequest};
use flate2::read::GzDecoder;
use serde_json::{json, Value};

fn load(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).expect("fixture")).read_to_string(&mut s).expect("gzip");
    serde_json::from_str(&s).expect("json")
}

fn request(case: &Value) -> MockRequest {
    serde_json::from_value(case["request"].clone()).expect("the request reads")
}

fn run(name: &str, index: usize, case: &Value, live: Option<&Live>) -> MockAnswer {
    simulate(&request(case), live).unwrap_or_else(|e| panic!("{name} case {index}: refused: {}", e.message))
}

/// Run every advance of one fixture; returns the reasons the Python's runs stopped for.
fn check(name: &str) -> Vec<String> {
    let fixture = load(name);
    let live: Option<Live> = serde_json::from_value(fixture["live"].clone()).expect("the live rows read");
    let mut reasons = Vec::new();
    for (index, case) in fixture["cases"].as_array().unwrap().iter().enumerate() {
        let want = &case["expected"];
        let answer = run(name, index, case, live.as_ref());
        let got: Vec<Value> =
            answer.picks.iter().map(|p| json!({"overall_pick": p.overall_pick, "player_id": p.player_id})).collect();
        let made: Vec<Value> = want["picks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!({"overall_pick": p["overall_pick"], "player_id": p["player_id"]}))
            .collect();
        let first = got.iter().zip(&made).position(|(a, b)| a != b);
        assert!(
            first.is_none() && got.len() == made.len(),
            "{name} case {index}: {} picks for {}, first difference at {:?}: got {:?}, want {:?}",
            got.len(),
            made.len(),
            first,
            first.map(|i| &got[i]),
            first.map(|i| &made[i]),
        );
        let reason = want["stopped_reason"].as_str().unwrap();
        let stopped = serde_json::to_value(&answer.stopped).unwrap();
        if reason == "cap_blocked" || reason == "pool_exhausted" {
            // a run that stopped short says where, why and for which seat
            let expected = json!({"at": want["stopped_at"], "reason": reason, "seat": want["blocked_slot"]});
            assert_eq!(stopped, expected, "{name} case {index}");
        } else {
            // every turn sent was played: the backend knows whether that was the end or my turn
            assert!(stopped.is_null(), "{name} case {index}: {stopped}");
            assert_eq!(got.len(), case["request"]["turns"].as_array().unwrap().len(), "{name} case {index}");
        }
        assert_eq!(json!(answer.by_value), want["by_value"], "{name} case {index}");
        assert_eq!(answer.live_as_of.is_some(), answer.by_value && live.is_some(), "{name} case {index}");
        reasons.push(reason.to_string());
    }
    reasons
}

#[test]
fn the_market_s_queue_drafts_the_python_s_draft() {
    let reasons = check("mock_market");
    assert_eq!(reasons.len(), 10);
    assert!(reasons.iter().any(|r| r == "end") && reasons.iter().any(|r| r == "my_turn"));
    // two rooms draft differently: the room is in the draw
    let fixture = load("mock_market");
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases[0]["request"]["candidates"], cases[5]["request"]["candidates"]);
    assert_ne!(cases[0]["expected"]["picks"], cases[5]["expected"]["picks"]);
}

#[test]
fn a_seat_at_its_caps_stops_the_run() {
    let reasons = check("mock_caps");
    assert!(reasons.iter().any(|r| r == "cap_blocked"), "{reasons:?}");
}

#[test]
fn a_queue_that_runs_out_stops_the_run() {
    let reasons = check("mock_exhausted");
    assert!(reasons.iter().all(|r| r == "pool_exhausted"), "{reasons:?}");
}

#[test]
fn with_no_market_the_seats_draft_by_our_own_board() {
    assert_eq!(check("mock_by_value"), ["end", "my_turn"]);
    assert_eq!(check("mock_by_value_live"), ["my_turn"]);
}

/// The promise the room's copy makes: advancing turn by turn makes exactly the draft one call
/// makes. The second call is sent what the backend would send after writing the first's picks.
#[test]
fn a_room_advanced_in_two_calls_drafts_what_one_call_drafts() {
    let fixture = load("mock_market");
    let whole = request(&fixture["cases"][0]);
    let all = simulate(&whole, None).unwrap();
    assert!(all.stopped.is_none());
    for cut in [1usize, 7, 50, 127] {
        let mut first = whole.clone();
        first.turns.truncate(cut);
        let head = simulate(&first, None).unwrap();
        assert_eq!(head.picks[..], all.picks[..cut], "the first {cut} turns");

        let mut second = whole.clone();
        second.turns.drain(..cut);
        let taken: BTreeSet<i64> = head.picks.iter().map(|p| p.player_id).collect();
        for (pick, turn) in head.picks.iter().zip(&whole.turns) {
            second.seats.entry(turn.seat.unwrap()).or_default().push(pick.player_id);
        }
        second.drafted.extend(taken.iter().copied());
        second.candidates.as_mut().unwrap().retain(|c| !taken.contains(&c.player_id));
        let rest = simulate(&second, None).unwrap();
        assert_eq!(rest.picks[..], all.picks[cut..], "the turns after the first {cut}");
    }
}

#[test]
fn a_mock_the_backend_never_sends_is_refused() {
    let fixture = load("mock_market");
    let mut body = fixture["cases"][0]["request"].clone();
    body["candidates"] = Value::Null;
    let req: MockRequest = serde_json::from_value(body).unwrap();
    let refused = simulate(&req, None).unwrap_err();
    assert_eq!(refused.code, "DRAFT_BAD_REQUEST");
    assert!(refused.message.contains("queue"), "{}", refused.message);

    let mut body = fixture["cases"][0]["request"].clone();
    body["turns"] = json!([{"overall_pick": 5, "seat": 1}, {"overall_pick": 4, "seat": 2}]);
    let req: MockRequest = serde_json::from_value(body).unwrap();
    assert_eq!(simulate(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");
}
