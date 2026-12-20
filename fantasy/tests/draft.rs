//! Parity with the backend's Python for the Draft lab's board: each `draft_*` fixture is a made-up
//! room run through `DraftBoardService._fetch_inputs` and `_build_board`, written with the request
//! the backend sends for the same facts and the live projection's rows as the route reads them off
//! the engine's state (`gen_draft.py`). The port gives the same board: every player in the same
//! place on the big board and in the room, every number the same to the rounding the board shows,
//! every sentence on a pick card word for word.
//!
//! The fixtures are frozen. Step 5d deleted that Python (backend commit `fa0fdd3` is the last
//! that has it), so `gen_draft.py` runs only against a checkout of that commit and nothing makes
//! new cases: they pin these boards as the Python built them. The rules behind the numbers are
//! worked by hand in `draft_rules.rs`, which is where a rule changed on purpose is stated.

use std::collections::BTreeMap;
use std::io::Read;

use fantasy::draft::{board, DraftRequest, Live};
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

struct Report {
    name: String,
    checked: usize,
    wrong: Vec<String>,
}

impl Report {
    fn check(&mut self, what: &str, got: &Value, want: &Value) {
        self.checked += 1;
        if !same(got, want) {
            self.wrong.push(format!("{what}: got {got}, want {want}"));
        }
    }

    fn done(self) {
        assert!(
            self.wrong.is_empty(),
            "{}: {} of {} checks differ, first:\n{}",
            self.name,
            self.wrong.len(),
            self.checked,
            self.wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
        );
        assert!(self.checked > 1_000, "{}: only {} checks ran", self.name, self.checked);
    }
}

/// The fields of a board row the answer carries under the same name.
const ROW_FIELDS: [&str; 18] = [
    "cv_rank",
    "value",
    "value_source",
    "team",
    "season_games",
    "fpts_avg",
    "season_gp",
    "season_fpts_avg",
    "market_delta",
    "fit_value",
    "fit_rank",
    "availability",
    "cap_blocked",
    "room_rank",
    "room_score",
    "injury_status",
    "categories",
    "category_z",
];

fn playoff_of(row: &Value) -> Value {
    if row["playoff_games"].is_null() {
        Value::Null
    } else {
        json!({"games": row["playoff_games"], "light": row["playoff_light_games"], "per_week": row["playoff_games_by_week"]})
    }
}

fn check_room(name: &str) -> Value {
    let case = load(name);
    let req: DraftRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let live: Option<Live> = serde_json::from_value(case["live"].clone()).expect("live rows");
    let answer = serde_json::to_value(board(&req, live.as_ref()).expect("an answer")).expect("json");
    let want = &case["expected"];
    let meta = &want["meta"];
    let mut report = Report { name: name.to_string(), checked: 0, wrong: Vec::new() };

    let players: BTreeMap<i64, &Value> =
        answer["players"].as_array().unwrap().iter().map(|p| (p["player_id"].as_i64().unwrap(), p)).collect();
    let market_only: BTreeMap<i64, &Value> =
        answer["market_only"].as_array().unwrap().iter().map(|p| (p["player_id"].as_i64().unwrap(), p)).collect();

    // the rows: everyone still on the board
    let rows = want["data"].as_array().unwrap();
    let mut valued = 0;
    for row in rows {
        let id = row["player_id"].as_i64().unwrap();
        if row["value_source"] == "market" {
            let Some(got) = market_only.get(&id) else {
                report.wrong.push(format!("player {id} is not among the players nothing values"));
                continue;
            };
            for field in ["team", "availability", "cap_blocked", "injury_status"] {
                report.check(&format!("{id} {field}"), &got[field], &row[field]);
            }
            report.check(&format!("{id} playoff"), &got["playoff"], &playoff_of(row));
            continue;
        }
        valued += 1;
        let Some(got) = players.get(&id) else {
            report.wrong.push(format!("player {id} is not valued"));
            continue;
        };
        report.check(&format!("{id} available"), &got["available"], &json!(true));
        for field in ROW_FIELDS {
            report.check(&format!("{id} {field}"), &got[field], &row[field]);
        }
        report.check(&format!("{id} score"), &got["score"], &row["score"]);
        report.check(&format!("{id} playoff"), &got["playoff"], &playoff_of(row));
        // a reason beside his rank is read from what the live projection recorded about him
        if !row["rank_reason"].is_null() {
            report.check(&format!("{id} has live parts"), &json!(got["live_parts"].is_object()), &json!(true));
        }
    }
    let open = players.values().filter(|p| p["available"] == true).count();
    report.check("valued rows still on the board", &json!(open), &json!(valued));

    // the board's counts and what stands beside it
    report.check("pool size", &json!(players.len()), &meta["pool_size"]);
    report.check("projection count", &answer["counts"]["projection"], &meta["projection_count"]);
    report.check("baseline count", &answer["counts"]["baseline"], &meta["baseline_count"]);
    report.check("market-only count", &json!(market_only.len()), &meta["market_only_count"]);
    report.check("rank source", &answer["rank_source"], &meta["rank_source"]);
    report.check("congestion", &answer["congestion"], &meta["congestion"]);
    report.check("playoffs", &answer["playoffs"], &meta["playoffs"]);
    match answer["fit"].as_object() {
        Some(fit) => {
            report.check("punts", &fit["punts"], &meta["punts"]);
            report.check("category need", &fit["needs"], &meta["category_need"]);
            report.check("pace source", &fit["pace_source"], &meta["pace_source"]);
            report.check("seats drafted", &fit["seats_drafted"], &meta["seats_drafted"]);
        }
        None => {
            report.check("no category need", &json!([]), &meta["category_need"]);
            report.check("no pace source", &Value::Null, &meta["pace_source"]);
        }
    }
    let in_season = &answer["in_season"];
    if meta["in_season"].is_null() {
        report.check("not in season", in_season, &Value::Null);
    } else {
        for field in [
            "games_from",
            "model",
            "live_as_of",
            "live",
            "prior_games",
            "blended",
            "season_only",
            "injured_since_projection",
        ] {
            report.check(&format!("in season {field}"), &in_season[field], &meta["in_season"][field]);
        }
    }

    // the pick cards: every term and every sentence
    let cards = answer["recommendations"].as_array().unwrap();
    let wanted = want["recommendations"].as_array().unwrap();
    report.check("cards", &json!(cards.len()), &json!(wanted.len()));
    for (got, card) in cards.iter().zip(wanted) {
        let id = card["player_id"].as_i64().unwrap();
        for field in [
            "player_id",
            "primary_position",
            "value",
            "season_value",
            "vorp",
            "score",
            "source",
            "market_rank",
            "cv_rank",
            "components",
        ] {
            report.check(&format!("card {id} {field}"), &got[field], &card[field]);
        }
        // the backend puts his name in front of the sentence
        let sentence = format!("{}: {}", card["name"].as_str().unwrap(), got["reason"].as_str().unwrap());
        report.check(&format!("card {id} reason"), &json!(sentence), &card["reason"]);
    }

    // my roster: the players the board values
    for entry in want["roster"].as_array().unwrap() {
        let id = entry["player_id"].as_i64().unwrap();
        if entry["value"].is_null() {
            continue;
        }
        let Some(got) = players.get(&id) else {
            report.wrong.push(format!("my player {id} is not valued"));
            continue;
        };
        report.check(&format!("mine {id} available"), &got["available"], &json!(false));
        for field in ["value", "value_source", "team", "injury_status"] {
            report.check(&format!("mine {id} {field}"), &got[field], &entry[field]);
        }
    }
    report.done();
    answer
}

#[test]
fn a_points_league_before_opening_night() {
    let answer = check_room("draft_points_preseason");
    assert!(answer["fit"].is_null() && answer["in_season"].is_null());
    assert_eq!(answer["playoffs"]["source"], "league");
}

#[test]
fn a_category_league_with_punts() {
    let answer = check_room("draft_categories_punts");
    assert_eq!(answer["fit"]["punts"], json!(["ft_pct", "tov"]));
    assert_eq!(answer["rank_source"], "espn");
    assert_eq!(answer["playoffs"]["source"], "yahoo_weeks_assumed");
}

#[test]
fn a_roto_league_in_season_on_the_blend() {
    let answer = check_room("draft_roto_blend");
    assert_eq!(answer["in_season"]["model"], "season-blend-1");
    assert!(answer["playoffs"].is_null(), "roto has no playoffs");
}

#[test]
fn a_room_with_no_league_on_the_live_projection() {
    let answer = check_room("draft_points_live");
    assert_eq!(answer["in_season"]["model"], "three-part-1");
    assert!(answer["in_season"]["live"].as_u64().unwrap() > 200);
    assert_eq!(answer["playoffs"]["source"], "espn_default");
}

#[test]
fn a_category_league_on_the_live_projection() {
    let answer = check_room("draft_categories_live");
    assert_eq!(answer["in_season"]["model"], "three-part-1");
    assert_eq!(answer["fit"]["punts"], json!(["blk"]));
}

#[test]
fn the_stateless_board_of_a_league_that_never_synced() {
    let answer = check_room("draft_stateless");
    // nothing to order ESPN's cards by: the room score orders them
    assert_eq!(answer["rank_source"], "cv");
    assert!(answer["playoffs"].is_null(), "no calendar, no playoff weeks");
    assert_eq!(answer["congestion"]["evaluated"], 0);
}

#[test]
fn a_room_before_its_first_pick() {
    let answer = check_room("draft_empty_room");
    assert!(answer["players"].as_array().unwrap().iter().all(|p| p["available"] == true));
}

#[test]
fn the_live_rows_are_left_out_of_a_board_that_counts_from_another_day() {
    // the route hands the board the engine's rows only where the state can price its day
    // (`live_from`); without them an in-season board stands on the blend
    let case = load("draft_points_live");
    let req: DraftRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let blended = board(&req, None).expect("an answer");
    let season = blended.in_season.expect("in season");
    assert_eq!(season.model, "season-blend-1");
    assert_eq!((season.live, season.live_as_of), (0, None));
    assert!(blended.players.iter().all(|p| p.value_source != "live" && p.live_parts.is_none()));
}

#[test]
fn a_player_sent_twice_is_explained_by_the_row_that_priced_him() {
    let case = load("draft_points_live");
    let req: DraftRequest = serde_json::from_value(case["request"].clone()).expect("request");
    let mut live = case["live"].clone();
    let rows = live["rows"].as_array_mut().expect("live rows");
    let explained = rows
        .iter()
        .find(|r| r["parts"].as_object().is_some_and(|p| !p.is_empty()))
        .cloned()
        .expect("a live row with its parts");
    let id = explained["player_id"].as_i64().expect("an id");
    // the same player again with no explanation: this row prices him, so he has none
    let mut again = explained;
    again["parts"] = json!({});
    rows.push(again);
    let live: Live = serde_json::from_value(live).expect("live");
    let answer = board(&req, Some(&live)).expect("an answer");
    let player = answer.players.iter().find(|p| p.player_id == id).expect("on the board");
    assert_eq!(player.value_source, "live");
    assert!(player.live_parts.is_none());
}

#[test]
fn a_request_the_backend_never_sends_is_refused() {
    let case = load("draft_empty_room");
    let mut body = case["request"].clone();
    body["league"]["format"] = json!("auction");
    let req: DraftRequest = serde_json::from_value(body).expect("request");
    assert_eq!(board(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");

    let mut body = case["request"].clone();
    body["room"]["rank_source"] = json!("yahoo");
    let req: DraftRequest = serde_json::from_value(body).expect("request");
    assert_eq!(board(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");

    let mut body = case["request"].clone();
    body["league"]["weights"] = json!([["ejections", -3.0]]);
    let req: DraftRequest = serde_json::from_value(body).expect("request");
    assert_eq!(board(&req, None).unwrap_err().code, "DRAFT_BAD_REQUEST");

    // a category sent twice would be summed twice and kept once
    let case = load("draft_categories_punts");
    let mut body = case["request"].clone();
    let first = body["league"]["categories"][0].clone();
    body["league"]["categories"].as_array_mut().expect("categories").push(first);
    let req: DraftRequest = serde_json::from_value(body).expect("request");
    let refused = board(&req, None).unwrap_err();
    assert_eq!(refused.code, "DRAFT_BAD_REQUEST");
    assert!(refused.message.contains("sent twice"), "{}", refused.message);
}
