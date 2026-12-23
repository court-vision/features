//! What the terminal reads to manage a team (`terminal::read`): on the Week desk's sample week, whose
//! players and scores are known (`fixtures/gen_sample.py` wrote it), and on the macros' random weeks,
//! where every ask has to be answered and hold together.

mod answers;

use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::DeskFacts;
use fantasy::terminal::read::{answer, ReadRequest};
use fantasy::week::facts::Facts;
use fantasy::week::BAD_ASK;
use serde::Deserialize;
use serde_json::{json, Value};

fn sample() -> ReadRequest {
    answers::one("sample_week.json.gz")
}

fn read(req: &ReadRequest, ask: Value) -> Value {
    let req = ReadRequest { ask: serde_json::from_value(ask).expect("an ask"), ..req.clone() };
    serde_json::to_value(answer(&req).expect("an answer")).expect("json")
}

fn refused(req: &ReadRequest, ask: Value) -> String {
    let req = ReadRequest { ask: serde_json::from_value(ask).expect("an ask"), ..req.clone() };
    let refused = answer(&req).expect_err("refused");
    assert_eq!(refused.code, BAD_ASK);
    refused.message
}

fn rows<'v>(v: &'v Value, at: &str) -> &'v Vec<Value> {
    v.pointer(at).and_then(Value::as_array).unwrap_or_else(|| panic!("no {at}"))
}

fn names(rows: &[Value]) -> Vec<&str> {
    rows.iter().filter_map(|r| r["player"]["name"].as_str()).collect()
}

fn named<'v>(rows: &'v [Value], name: &str) -> &'v Value {
    rows.iter().find(|r| r["player"]["name"] == name).unwrap_or_else(|| panic!("no {name}"))
}

// ---- matchup ----

#[test]
fn a_matchup_opens_on_today_spot_against_spot() {
    let m = read(&sample(), json!({"what": "matchup"}));
    assert_eq!(m["week"], json!({"period": 4, "range": "Nov 9 \u{2013} 15"}));
    assert_eq!((&m["you"]["name"], &m["you"]["now"]), (&json!("Paint Beasts"), &json!(449.5)));
    assert_eq!((&m["opp"]["name"], &m["opp"]["now"]), (&json!("Splash Dept."), &json!(477.5)));
    assert_eq!(m["record"], Value::Null);
    let day = &m["day"];
    assert_eq!((&day["key"], &day["kind"]), (&json!("tue"), &json!("today")));
    assert_eq!((&day["you"]["actual"], &day["you"]["live"]), (&json!(140.0), &json!(3)));

    // Jokić, live, leads Bam Adebayo's finished game at center.
    let center = rows(&m, "/day/rows").iter().find(|r| r["slot"] == "C").expect("a center");
    assert_eq!(center["you"]["player"]["name"], "Nikola Jokić");
    assert_eq!(center["you"]["game"], json!({"state": "live", "text": "HOU Q3 4:12"}));
    assert_eq!(center["opp"]["game"], json!({"state": "final", "text": "TOR final"}));
    assert_eq!(center["edge"], "you");
    // Ruled out: no points, no edge from him.
    let point = &rows(&m, "/day/rows")[0]["you"];
    assert_eq!((&point["health"], &point["points"], &point["counts"]), (&json!("out"), &Value::Null, &json!(false)));
}

#[test]
fn a_matchup_shows_the_day_asked_for_in_the_readers_zone() {
    let req = ReadRequest { tz: Some("America/Chicago".into()), ..sample() };
    let text = |req: &ReadRequest| {
        let m = read(req, json!({"what": "matchup", "day": 1}));
        let bench = rows(&m, "/day/rows").iter().filter_map(|r| r["you"].as_object());
        let white = bench.into_iter().find(|y| y["player"]["name"] == "Derrick White").expect("Derrick White");
        white["game"]["text"].as_str().map(str::to_string)
    };
    assert_eq!(text(&req).as_deref(), Some("@LAL 9:30P"));
    assert_eq!(text(&sample()).as_deref(), Some("@LAL 10:30P"));

    let monday = read(&req, json!({"what": "matchup", "day": 0}));
    assert_eq!(monday["day"]["you"]["actual"], 309.5);
    assert_eq!(refused(&req, json!({"what": "matchup", "day": 7})), "the week has no day 7");
}

#[test]
fn a_past_game_he_sat_out_has_no_points() {
    let mut req = sample();
    let monday = &mut req.week.week.days[0];
    let mine = &mut monday.your_team.roster;
    let him = mine.iter_mut().find(|p| p.had_game == Some(true) && p.fpts.is_some()).expect("one who played");
    let name = him.name.clone();
    him.fpts = None;
    let m = read(&req, json!({"what": "matchup", "day": 0}));
    let you = rows(&m, "/day/rows").iter().map(|r| &r["you"]).find(|y| y["player"]["name"] == name.as_str());
    let you = you.expect("his row");
    assert_eq!(you["game"]["state"], "dnp");
    assert_eq!((&you["points"], &you["projected"]), (&Value::Null, &json!(false)));
}

#[test]
fn a_category_matchup_is_scored_in_categories() {
    let mut req = sample();
    let live = req.week.live.as_mut().expect("live");
    live.scoring_format = Some("categories".into());
    let item = |key: &str, you: f64, opp: f64, higher: bool| json!({"key": key, "label": key.to_uppercase(), "you": you, "opp": opp, "higher_is_better": higher, "is_rate": false});
    let items = [item("pts", 300.0, 280.0, true), item("tov", 40.0, 30.0, false), item("blk", 9.0, 9.0, true)];
    live.category_comparison = serde_json::from_value(json!({"items": items})).expect("a comparison");
    let m = read(&req, json!({"what": "matchup"}));
    assert_eq!(m["record"], json!({"won": 1, "lost": 1, "tied": 1}));
    assert_eq!((&m["you"]["now"], &m["opp"]["projected"]), (&Value::Null, &Value::Null));
    let leaders: Vec<&Value> = rows(&m, "/categories").iter().map(|c| &c["leader"]).collect();
    assert_eq!(leaders, [&json!("you"), &json!("opp"), &Value::Null]);
}

// ---- free agents ----

#[test]
fn free_agents_are_ranked_by_what_they_add_to_the_week() {
    let f = read(&sample(), json!({"what": "free_agents", "n": 3}));
    assert_eq!(f["day"], Value::Null);
    // Tonight's games are under way, so an add made now counts from Wednesday.
    assert_eq!(f["addsFrom"]["key"], "wed");
    assert_eq!((f["room"].as_i64(), f["found"].as_u64()), (Some(0), Some(24)));
    // The roster is full: everyone comes in for the cheapest player who can go, never the protected
    // one nor the one leaving for a pickup.
    let drop = f["drop"]["name"].as_str().expect("a drop");
    assert!(!["Walker Kessler", "Keegan Murray"].contains(&drop), "{drop}");
    let adds: Vec<f64> = rows(&f, "/rows").iter().map(|r| r["week"].as_f64().expect("a gain")).collect();
    assert_eq!(adds.len(), 3);
    assert!(adds.windows(2).all(|w| w[0] >= w[1]), "{adds:?}");
}

#[test]
fn a_days_free_agents_all_play_it() {
    let f = read(&sample(), json!({"what": "free_agents", "day": 3, "pos": "g"}));
    assert_eq!((&f["day"]["label"], &f["scheduled"]), (&json!("Thu 11/12"), &json!(true)));
    let list = rows(&f, "/rows");
    assert!(!list.is_empty());
    for r in list {
        assert_eq!(r["plays"][0], 3, "weighed from Thursday on: {r}");
        assert!(r["opp"].is_string());
        assert!(r["player"]["pos"].as_str().is_some_and(|p| p.contains('G')), "{r}");
    }
    let day: Vec<f64> = list.iter().map(|r| r["day"].as_f64().expect("a gain")).collect();
    assert!(day.windows(2).all(|w| w[0] >= w[1]), "{day:?}");
}

#[test]
fn a_waiver_filter_splits_the_list() {
    let req = sample();
    let all = read(&req, json!({"what": "free_agents", "n": 50}))["found"].as_u64();
    let some = |status: &str| {
        let f = read(&req, json!({"what": "free_agents", "n": 50, "status": status}));
        assert!(rows(&f, "/rows").iter().all(|r| r["waivers"] == (status == "waivers")));
        f["found"].as_u64().expect("a count")
    };
    assert_eq!(Some(some("waivers") + some("free")), all);
}

#[test]
fn a_day_no_add_can_reach_is_refused_in_words() {
    let req = sample();
    assert_eq!(refused(&req, json!({"what": "free_agents", "day": 0})), "Mon 11/9 is already played");
    assert_eq!(
        refused(&req, json!({"what": "free_agents", "day": 1})),
        "too late for Tue 11/10: an add made now counts from Wed 11/11"
    );
    let bad = refused(&req, json!({"what": "free_agents", "pos": "PG,X"}));
    assert_eq!(bad, "no position X: PG, SG, SF, PF, C, G or F");
}

// ---- the roster ----

#[test]
fn a_roster_says_what_is_up_with_each_player() {
    let r = read(&sample(), json!({"what": "roster"}));
    let list = rows(&r, "/rows");
    let maxey = named(list, "Tyrese Maxey");
    assert_eq!((&maxey["slot"], &maxey["health"]), (&json!("PG"), &json!("out")));
    assert_eq!(maxey["reason"], "Left Knee; Soreness");
    assert_eq!(maxey["left"], 0, "ruled out of every game left");
    assert_eq!(maxey["days"][1], json!({"state": "out", "opp": "@POR", "points": null, "counts": false}));
    assert_eq!(named(list, "Walker Kessler")["notes"], json!(["protected"]));
    assert_eq!(named(list, "Keegan Murray")["notes"], json!(["leaves Thu 11/12 for Scotty Pippen Jr."]));
    assert_eq!(list.last().map(|r| (&r["slot"], &r["player"])), Some((&json!("IR"), &Value::Null)));
}

#[test]
fn the_opponents_roster_is_in_lineup_order() {
    let r = read(&sample(), json!({"what": "roster", "them": true}));
    assert_eq!(r["team"], "Splash Dept.");
    let list = rows(&r, "/rows");
    let slots: Vec<&str> = list.iter().filter_map(|r| r["slot"].as_str()).collect();
    assert_eq!(slots, ["PG", "SG", "SF", "PF", "C", "G", "F", "UT", "UT", "UT", "BE", "BE", "BE"]);
    let wemby = named(list, "Victor Wembanyama");
    assert_eq!(wemby["days"][1], json!({"state": "live", "opp": "OKC", "points": 27.0, "counts": true}));
    assert_eq!(named(list, "Tyler Herro")["days"][1]["counts"], false, "on the bench");
}

// ---- the night's games ----

#[test]
fn a_nights_games_name_who_plays_in_them() {
    let n = read(&sample(), json!({"what": "games", "date": "2026-11-10"}));
    assert_eq!((&n["label"], &n["day"]["key"]), (&json!("Tue 11/10"), &json!("tue")));
    let game = |away: &str| rows(&n, "/games").iter().find(|g| g["away"] == away).expect("a game");
    let denver = game("HOU");
    assert_eq!(
        (&denver["state"], &denver["when"], &denver["awayScore"]),
        (&json!("live"), &json!("Q3 4:12"), &json!(91))
    );
    assert_eq!(names(rows(denver, "/you")), ["Nikola Jokić", "Alperen Şengün"]);
    let miami = game("TOR");
    assert_eq!((&miami["state"], &miami["when"]), (&json!("final"), &json!("final")));
    // Those in the lineup come first.
    let theirs: Vec<&Value> = rows(miami, "/opp").iter().map(|m| &m["counts"]).collect();
    assert_eq!(theirs, [&json!(true), &json!(false), &json!(false)]);
    let boston = game("BOS");
    assert_eq!((&boston["when"], &boston["homeScore"]), (&json!("10:30P"), &Value::Null));
}

#[test]
fn a_night_outside_a_team_is_its_games_alone() {
    let req = ReadRequest { week: Facts::default(), desk: DeskFacts::default(), ..sample() };
    let n = read(&req, json!({"what": "games", "date": "2026-11-10"}));
    assert_eq!(n["day"], Value::Null);
    assert_eq!(rows(&n, "/games").len(), sample().games.len());
    assert!(rows(&n, "/games").iter().all(|g| rows(g, "/you").is_empty() && rows(g, "/opp").is_empty()));
}

// ---- pickups ----

#[test]
fn pickups_say_when_and_why() {
    let mut req = sample();
    req.tz = Some("America/Chicago".into());
    let p = read(&req, json!({"what": "pickups"}));
    let waiting = &rows(&p, "/waiting")[0];
    assert_eq!((&waiting["day"], &waiting["add"]["name"]), (&json!("Thu 11/12"), &json!("Scotty Pippen Jr.")));
    assert_eq!(waiting["drop"]["name"], "Keegan Murray");
    assert!(waiting["at"].as_str().is_some_and(|t| t.starts_with("Wed 11/11 ")), "{waiting}");
    assert_eq!((&p["adds"]["scheduled"], &p["adds"]["left"]), (&json!(1), &json!(4)));

    let gone = |status: &str, reason: Option<&str>, detail: Option<&str>| {
        let mut p = sample().pickups[0].clone();
        (p.status, p.reason, p.detail) = (status.into(), reason.map(Into::into), detail.map(Into::into));
        p
    };
    req.pickups = vec![
        gone("executed", None, None),
        gone("skipped", Some("unavailable"), None),
        gone("failed", Some("espn_rejected"), Some("Roster is locked")),
        gone("expired", None, None),
        gone("pending", Some("a_new_reason"), None),
    ];
    let p = read(&req, json!({"what": "pickups"}));
    let notes: Vec<&Value> = rows(&p, "/done").iter().map(|r| &r["note"]).collect();
    assert_eq!(
        notes,
        ["on the bench", "he was no longer available", "Roster is locked", "that day's games started first"]
    );
    assert_eq!(rows(&p, "/waiting")[0]["note"], "waiting: a new reason");
}

// ---- any week ----

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    pool: Vec<FreeAgent>,
}

#[test]
fn every_ask_of_any_week_holds_together() {
    let cases: Vec<Case> = answers::cases("MACRO_PARITY", "macro_parity.json.gz");
    let (mut lists, mut refusals) = (0, 0);
    for c in cases {
        let days = c.facts.week.days.len();
        let req = ReadRequest { week: c.facts, desk: c.desk, pool: c.pool, ..ReadRequest::default() };
        let roster = read(&req, json!({"what": "roster"}));
        for r in rows(&roster, "/rows") {
            assert_eq!(rows(r, "/days").len(), days);
        }
        for day in 0..days {
            let m = read(&req, json!({"what": "matchup", "day": day}));
            assert_eq!(m["day"]["index"], day);
            for r in rows(&m, "/day/rows") {
                assert!(r["you"].is_object() || r["opp"].is_object() || r["edge"].is_null());
            }
            let ask = json!({"what": "free_agents", "day": day, "n": 50});
            let asked = ReadRequest { ask: serde_json::from_value(ask).expect("an ask"), ..req.clone() };
            match answer(&asked) {
                Ok(f) => {
                    let f = serde_json::to_value(f).expect("json");
                    lists += 1;
                    assert!(rows(&f, "/rows").iter().all(|r| rows(r, "/plays").contains(&json!(day))), "{f}");
                }
                Err(e) => {
                    refusals += 1;
                    assert!(e.message.contains("already played") || e.message.contains("too late"), "{}", e.message);
                }
            }
        }
    }
    assert!(lists > 20 && refusals > 20, "{lists} lists, {refusals} refusals");
}
