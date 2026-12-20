//! Parity with the backend's Python for the stats rankings' category scores: each case of the
//! `stats_*` fixtures is a made-up pool of stat lines run through `compute_category_scores`,
//! `category_values` and, with a matchup, the weighting of `services/stream_value.py`, written
//! with the request the backend sends for the same pool (`gen_stats.py`). The port gives the same
//! rows in the same order: every display value, z-score, score, value and matchup value, and
//! every category's margin and weight.
//!
//! The fixtures are frozen. Step 5d deleted the scorer and the matchup weighting's caller (backend
//! commit `fa0fdd3` is the last that has them), so `gen_stats.py` runs only against a checkout of
//! that commit and nothing makes new cases: they pin these scores as the Python gave them.

use std::io::Read;

use fantasy::stats::{scores, StatsRequest, MAX_CATEGORIES, MAX_FIGURE, MAX_KEY_LEN, MAX_ROWS};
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

const ROW_FIELDS: [&str; 6] = ["id", "values", "z", "score", "value", "matchup_value"];

/// Run every case of one fixture; returns (cases, values checked).
fn check(name: &str) -> (usize, usize) {
    let fixture = load(name);
    let cases = fixture["cases"].as_array().expect("cases");
    let mut checked = 0usize;
    let mut wrong: Vec<String> = Vec::new();
    for case in cases {
        let what = case["name"].as_str().unwrap();
        let req: StatsRequest = serde_json::from_value(case["request"].clone()).expect("the request reads");
        let answer = scores(&req).unwrap_or_else(|e| panic!("{name} / {what}: refused: {}", e.message));
        let got = serde_json::to_value(&answer).unwrap();
        let want = &case["expected"];

        let (rows, expected) = (got["rows"].as_array().unwrap(), want["rows"].as_array().unwrap());
        assert_eq!(rows.len(), expected.len(), "{name} / {what}: rows");
        for (i, (g, w)) in rows.iter().zip(expected).enumerate() {
            for field in ROW_FIELDS {
                checked += 1;
                if !same(&g[field], &w[field]) {
                    wrong.push(format!("{what}: row {i} {field}: got {}, want {}", g[field], w[field]));
                }
            }
        }
        checked += 1;
        if !same(&got["weights"], &want["weights"]) {
            wrong.push(format!("{what}: weights: got {}, want {}", got["weights"], want["weights"]));
        }
    }
    assert!(
        wrong.is_empty(),
        "{name}: {} of {checked} differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
    (cases.len(), checked)
}

#[test]
fn the_scores_are_the_pythons() {
    let (cases, checked) = check("stats_scores");
    assert!(cases >= 13 && checked > 15_000, "{cases} cases, {checked} values");
}

#[test]
fn the_matchup_values_are_the_pythons() {
    let (cases, checked) = check("stats_matchup");
    assert!(cases >= 8 && checked > 15_000, "{cases} cases, {checked} values");
}

fn request(body: Value) -> StatsRequest {
    serde_json::from_value(body).expect("the request reads")
}

fn two_players() -> Value {
    json!([
        {"id": 1, "line": {"pts": 30.0, "blk": 3.0, "fgm": 11.0, "fga": 20.0}, "tiebreak": 55.0},
        {"id": 2, "line": {"pts": 10.0, "blk": 0.0, "fgm": 2.0, "fga": 8.0}, "tiebreak": 20.0},
    ])
}

#[test]
fn a_better_line_scores_higher_and_a_rate_reads_as_a_fraction() {
    let answer = scores(&request(json!({
        "categories": [{"key": "pts"}, {"key": "fg_pct", "numerator": "fgm", "denominator": "fga"}],
        "rows": two_players(),
    })))
    .unwrap();
    assert_eq!(answer.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
    let wemby = &answer.rows[0];
    assert_eq!(wemby.values["pts"], Some(30.0));
    assert_eq!(wemby.values["fg_pct"], Some(0.55));
    // two players sit one standard deviation either side of their mean, on both categories
    assert_eq!((wemby.z["pts"], wemby.z["fg_pct"], wemby.score), (1.0, 1.0, 2.0));
    assert_eq!((wemby.value, answer.rows[1].value), (35.0, 15.0));
    assert!(wemby.matchup_value.is_none() && answer.weights.is_none());
}

#[test]
fn a_matchup_leans_the_value_toward_the_close_category() {
    // points are a dead heat and blocks are long gone: the weight is nearly all on points
    let answer = scores(&request(json!({
        "categories": [{"key": "pts"}, {"key": "blk"}],
        "rows": [
            {"id": 1, "line": {"pts": 30.0, "blk": 0.0}},
            {"id": 2, "line": {"pts": 10.0, "blk": 3.0}},
        ],
        "matchup": {"margins": [{"key": "pts", "you": 500.0, "opp": 500.0},
                                {"key": "blk", "you": 10.0, "opp": 200.0}], "games": 3.0},
    })))
    .unwrap();
    let weights = answer.weights.unwrap();
    assert_eq!((weights[0].key.as_str(), weights[0].margin, weights[0].weight), ("pts", 0.0, 1.0));
    assert_eq!((weights[1].key.as_str(), weights[1].margin), ("blk", -190.0));
    assert!(weights[1].weight < 0.01);
    // on the plain score the two are level; for this matchup the scorer is worth far more
    let by_id = |id: i64| answer.rows.iter().find(|r| r.id == id).unwrap();
    assert_eq!(by_id(1).value, by_id(2).value);
    assert!(by_id(1).matchup_value.unwrap() > 30.0 && by_id(2).matchup_value.unwrap() < 20.0);
}

#[test]
fn a_request_the_backend_never_sends_is_refused() {
    let refused = |body: Value| {
        let err = scores(&request(body)).expect_err("refused");
        assert_eq!(err.code, "STATS_BAD_REQUEST");
        err.message
    };
    let rows = two_players;
    // a category no line carries, half a rate, and one named twice
    refused(json!({"categories": [{"key": "fg_pct"}], "rows": rows()}));
    refused(json!({"categories": [{"key": "fg_pct", "numerator": "fgm"}], "rows": rows()}));
    refused(json!({"categories": [{"key": "pts"}, {"key": "pts"}], "rows": rows()}));
    // a player twice
    refused(json!({"categories": [{"key": "pts"}],
                   "rows": [{"id": 1, "line": {"pts": 1.0}}, {"id": 1, "line": {"pts": 2.0}}]}));
    // a matchup that weighs a rate, misses a category, or names one that isn't scored
    let rate = json!({"key": "fg_pct", "numerator": "fgm", "denominator": "fga"});
    refused(json!({"categories": [rate], "rows": rows(),
                   "matchup": {"margins": [{"key": "fg_pct", "you": 0.5, "opp": 0.4}], "games": 1.0}}));
    refused(json!({"categories": [{"key": "pts"}, {"key": "blk"}], "rows": rows(),
                   "matchup": {"margins": [{"key": "pts", "you": 1.0, "opp": 2.0}], "games": 1.0}}));
    refused(json!({"categories": [{"key": "pts"}], "rows": rows(),
                   "matchup": {"margins": [{"key": "pts", "you": 1.0, "opp": 2.0},
                                           {"key": "blk", "you": 1.0, "opp": 2.0}], "games": 1.0}}));
    refused(json!({"categories": [{"key": "pts"}], "rows": rows(),
                   "matchup": {"margins": [{"key": "pts", "you": 1.0, "opp": 2.0}], "games": -1.0}}));
    // a stat under a name no line carries, which would score as zero
    assert!(refused(json!({"categories": [{"key": "pts"}],
                           "rows": [{"id": 1, "line": {"pts": 1.0}}, {"id": 2, "line": {"points": 30.0}}]}))
    .contains("points"));
    // a rate under a key longer than any category's (it would be written into every row, twice)
    let long = json!({"key": "x".repeat(MAX_KEY_LEN + 1), "numerator": "fgm", "denominator": "fga"});
    refused(json!({"categories": [long], "rows": rows()}));
    // figures larger than any stat, total or count of games: a spread or a swing could run past
    // what a float holds part of the way through and still leave plain, wrong numbers
    let huge = json!([{"id": 1, "line": {"pts": 1e308, "blk": 1.0}}, {"id": 2, "line": {"pts": 1e308, "blk": 2.0}}]);
    assert!(refused(json!({"categories": [{"key": "pts"}, {"key": "blk"}], "rows": huge})).contains("larger"));
    let over = json!([{"id": 1, "line": {"pts": 0.0}}, {"id": 2, "line": {"pts": MAX_FIGURE * 2.0}}]);
    assert!(refused(json!({"categories": [{"key": "pts"}], "rows": over})).contains("larger"));
    let tied = json!([{"id": 1, "line": {"pts": 1.0}, "tiebreak": -1e300}, {"id": 2, "line": {"pts": 2.0}}]);
    refused(json!({"categories": [{"key": "pts"}], "rows": tied}));
    refused(json!({"categories": [{"key": "blk"}], "rows": rows(),
                   "matchup": {"margins": [{"key": "blk", "you": 1e308, "opp": -1e308}], "games": 1.0}}));
    // a swing past a float would weigh the category 1 where it is 0.8
    let pair = json!([{"id": 1, "line": {"pts": 0.0}}, {"id": 2, "line": {"pts": 2.0}}]);
    assert!(refused(json!({"categories": [{"key": "pts"}], "rows": pair,
                           "matchup": {"margins": [{"key": "pts", "you": 1.0, "opp": 0.0}], "games": 1e308}}))
    .contains("games"));
    // a rate over next to no attempts is no number
    let rate = json!({"key": "fg_pct", "numerator": "fgm", "denominator": "fga"});
    let thin = json!([{"id": 1, "line": {"fgm": 1.0, "fga": 1e-320}}, {"id": 2, "line": {"fgm": 4.0, "fga": 9.0}}]);
    assert!(refused(json!({"categories": [rate], "rows": thin})).contains("too large"));
    // more than a pool holds, or a league scores
    let many: Vec<Value> = (0..=MAX_ROWS as i64).map(|id| json!({"id": id, "line": {"pts": 1.0}})).collect();
    refused(json!({"categories": [{"key": "pts"}], "rows": many}));
    let crowd: Vec<Value> = (0..=MAX_CATEGORIES).map(|_| json!({"key": "pts"})).collect();
    assert!(refused(json!({"categories": crowd, "rows": rows()})).contains("more categories"));
}
