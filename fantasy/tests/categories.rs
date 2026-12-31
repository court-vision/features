//! A category league on the engine (step 7b): the what-if's totals, record and win chance, and the
//! streamer list's order by category value.
//!
//! Without the engine a category what-if is the backend's own: `CategoryScoring.project` and
//! `compare`, and `matchup_odds.categories_chance`, on the case below (the figures in
//! `the_backends_figures_without_the_engine` were read off the backend's Python on these inputs).
//! With the engine, every game it prices adds the night's line times the chance he plays it.

use std::collections::{BTreeMap, HashMap};

use basketball::{spread::tens, stat_line, Weights};
use chrono::NaiveDate;
use engine::model::Line;
use fantasy::matchup::{answer, MatchupRequest, BAD};
use fantasy::price::{ByKind, Night, NightLine, Pricer, Projected, Scoring, Source};
use fantasy::stream::{self, StreamRequest};
use serde_json::{json, Value};
use sport::StatLine;

const START: &str = "2026-12-14";

fn day(d: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 14).unwrap() + chrono::Duration::days(d)
}

fn nine() -> Value {
    json!([
        {"key": "fg_pct", "numerator": "fgm", "denominator": "fga"},
        {"key": "ft_pct", "numerator": "ftm", "denominator": "fta"},
        {"key": "fg3m"}, {"key": "pts"}, {"key": "reb"}, {"key": "ast"}, {"key": "stl"}, {"key": "blk"},
        {"key": "tov", "higher_is_better": false}
    ])
}

fn line_a() -> Value {
    json!({"pts": 24.0, "reb": 9.5, "ast": 3.1, "stl": 1.1, "blk": 2.4, "tov": 2.6, "fgm": 9.0, "fga": 17.5,
           "fg3m": 1.5, "fg3a": 4.5, "ftm": 4.5, "fta": 5.5})
}

fn line_b() -> Value {
    json!({"pts": 15.0, "reb": 4.0, "ast": 6.5, "stl": 1.4, "blk": 0.3, "tov": 2.0, "fgm": 5.5, "fga": 12.5,
           "fg3m": 2.2, "fg3a": 6.0, "ftm": 1.8, "fta": 2.1})
}

fn line_c() -> Value {
    json!({"pts": 18.0, "reb": 6.0, "ast": 2.0, "stl": 0.8, "blk": 0.6, "tov": 1.2, "fgm": 6.5, "fga": 14.0,
           "fg3m": 2.5, "fg3a": 6.5, "ftm": 2.5, "fta": 3.0})
}

/// Week of Dec 14 (days 0-6), today Wednesday (day 2): your two players, the opponent's one.
fn request(moves: Value, adds: Value) -> Value {
    json!({
        "start": START, "today": "2026-12-16", "last_day": 6, "weights": {}, "categories": nine(),
        "base": [
            {"totals": {"fg_pct": 0.4812, "ft_pct": 0.7905, "fg3m": 31.0, "pts": 402.0, "reb": 160.0, "ast": 95.0,
                        "stl": 22.0, "blk": 15.0, "tov": 48.0},
             "raw": {"fgm": 153.0, "fga": 318.0, "ftm": 68.0, "fta": 86.0, "fg3m": 31.0, "fg3a": 92.0}},
            {"totals": {"fg_pct": 0.4655, "ft_pct": 0.8125, "fg3m": 40.0, "pts": 420.0, "reb": 150.0, "ast": 101.0,
                        "stl": 25.0, "blk": 11.0, "tov": 52.0},
             "raw": {"fgm": 155.0, "fga": 333.0, "ftm": 78.0, "fta": 96.0, "fg3m": 40.0, "fg3a": 110.0}}
        ],
        "current": [0.0, 0.0],
        "you": [
            {"player_id": 1641705, "name": "Victor Wembanyama", "value": 40.0, "game_days": [2, 4, 6], "line": line_a()},
            {"player_id": 2, "name": "Guard B", "value": 30.0, "game_days": [3, 5], "line": line_b()}
        ],
        "opponent": [
            {"player_id": 3, "name": "Wing C", "value": 28.0, "game_days": [2, 3, 5, 6], "line": line_c()}
        ],
        "adds": adds,
        "moves": moves
    })
}

fn rows(a: &Value) -> BTreeMap<String, (f64, f64, f64)> {
    a["categories"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let f = |k: &str| r[k].as_f64().unwrap();
            (r["key"].as_str().unwrap().to_string(), (f("you_before"), f("you_after"), f("opponent")))
        })
        .collect()
}

#[test]
fn the_backends_figures_without_the_engine() {
    let req: MatchupRequest = serde_json::from_value(request(json!([]), json!([]))).unwrap();
    let a = serde_json::to_value(answer(&req, None).unwrap()).unwrap();
    let got = rows(&a);
    // the backend's projection on these inputs
    let you = [
        ("fg_pct", 0.4829),
        ("ft_pct", 0.7976),
        ("fg3m", 39.9),
        ("pts", 504.0),
        ("reb", 196.5),
        ("ast", 117.3),
        ("stl", 28.1),
        ("blk", 22.8),
        ("tov", 59.8),
    ];
    let opp = [
        ("fg_pct", 0.4653),
        ("ft_pct", 0.8148),
        ("fg3m", 50.0),
        ("pts", 492.0),
        ("reb", 174.0),
        ("ast", 109.0),
        ("stl", 28.2),
        ("blk", 13.4),
        ("tov", 56.8),
    ];
    for ((k, y), (_, o)) in you.iter().zip(opp.iter()) {
        let (before, after, theirs) = got[*k];
        assert!((before - y).abs() < 1e-9 && (after - y).abs() < 1e-9, "{k}: {before} {after} vs {y}");
        assert!((theirs - o).abs() < 1e-9, "{k}: {theirs} vs {o}");
    }
    assert_eq!(a["categories"]["before"], json!({"wins": 5, "losses": 4, "ties": 0}));
    assert_eq!(a["categories"]["after"], a["categories"]["before"]);
    // `categories_chance` on the same races: 0.7898894332474128 (the error function within 1.5e-7)
    let chance = a["win_chance"]["before"].as_f64().unwrap();
    assert!((chance - 0.789_889_433).abs() < 1e-6, "{chance}");
    assert_eq!(a["priced"], json!(0));
}

#[test]
fn a_move_changes_hands_from_its_day() {
    // drop Guard B on day 4 (his day-5 game goes), add Big D for days 4 to 6 (his games on 4 and 6)
    let adds = json!([{"player_id": 4, "name": "Big D", "value": 25.0, "game_days": [4, 6],
                       "line": {"reb": 11.0, "blk": 2.0, "pts": 10.0, "fgm": 4.0, "fga": 7.0}}]);
    let req: MatchupRequest = serde_json::from_value(request(json!([{"day": 4, "add": 4, "drop": 2}]), adds)).unwrap();
    let a = serde_json::to_value(answer(&req, None).unwrap()).unwrap();
    let got = rows(&a);
    // rebounds: 160 + 9.5 x 3 + 4.0 (B's day-3 game) + 11 x 2
    assert!((got["reb"].1 - (160.0 + 28.5 + 4.0 + 22.0)).abs() < 1e-9, "{:?}", got["reb"]);
    assert!((got["ast"].1 - (95.0 + 9.3 + 6.5)).abs() < 1e-9, "{:?}", got["ast"]);
    assert_eq!(a["moves"][0]["add_games"], json!(2));
    assert_eq!(a["moves"][0]["drop_games"], json!(1));
    assert_eq!(a["categories"]["after"]["wins"], json!(5));
}

#[test]
fn a_category_what_if_needs_the_totals_so_far() {
    let mut body = request(json!([]), json!([]));
    body["base"] = Value::Null;
    let req: MatchupRequest = serde_json::from_value(body).unwrap();
    assert_eq!(answer(&req, None).unwrap_err().code, BAD);
    let mut body = request(json!([]), json!([]));
    body["weights"] = json!({"pts": 1.0});
    let req: MatchupRequest = serde_json::from_value(body).unwrap();
    assert_eq!(answer(&req, None).unwrap_err().code, BAD);
}

/// A baseball week (days 0 to 6, today day 4): a hitter with three games left and a pitcher with one
/// start, against a side whose only player hits.
fn baseball() -> Value {
    json!({
        "start": "2026-06-01", "today": "2026-06-05", "last_day": 6, "sport": "mlb", "weights": {},
        "categories": [
            {"key": "hr"},
            {"key": "k"},
            {"key": "era", "higher_is_better": false, "numerator": "er", "denominator": "outs", "per": 27.0},
            {"key": "ops", "numerator": "on_base", "denominator": "on_base_pa",
             "plus": {"numerator": "tb", "denominator": "ab"}}
        ],
        "base": [
            {"totals": {"hr": 6.0, "k": 41.0, "era": 3.6, "ops": 0.75},
             "raw": {"er": 16.0, "outs": 120.0, "on_base": 48.0, "on_base_pa": 150.0, "tb": 58.0, "ab": 134.0}},
            {"totals": {"hr": 9.0, "k": 0.0, "ops": 0.8},
             "raw": {"on_base": 50.0, "on_base_pa": 150.0, "tb": 62.0, "ab": 133.0}}
        ],
        "current": [0.0, 0.0],
        "you": [
            {"name": "A hitter", "value": 30.0, "game_days": [4, 5, 6],
             "line": {"hr": 0.25, "on_base": 1.6, "on_base_pa": 4.4, "tb": 2.0, "ab": 3.8}},
            {"name": "A pitcher", "value": 30.0, "game_days": [5], "line": {"k": 7.0, "er": 2.0, "outs": 18.0}}
        ],
        "opponent": [
            {"name": "Their hitter", "value": 25.0, "game_days": [4, 6],
             "line": {"hr": 0.1, "on_base": 1.3, "on_base_pa": 4.2, "tb": 1.5, "ab": 3.8}}
        ]
    })
}

#[test]
fn a_baseball_leagues_rates_are_its_own() {
    let req: MatchupRequest = serde_json::from_value(baseball()).unwrap();
    let a = serde_json::to_value(answer(&req, None).unwrap()).unwrap();
    let got = rows(&a);
    assert!((got["hr"].0 - 6.75).abs() < 1e-9 && (got["k"].0 - 48.0).abs() < 1e-9, "{got:?}");
    let ops = (48.0 + 4.8) / (150.0 + 13.2) + (58.0 + 6.0) / (134.0 + 11.4);
    assert_eq!(got["ops"].0, fantasy::round(ops, 4));
    // nobody of theirs pitches: they have no ERA, so nobody leads it, where 0 would have won it for them
    assert!(!got.contains_key("era"), "{got:?}");
    assert_eq!(a["categories"]["before"], json!({"wins": 1, "losses": 2, "ties": 1}));

    // with innings of their own it is 27 times the earned runs over the outs, and the lower one leads
    let mut body = baseball();
    body["base"][1]["totals"]["era"] = json!(4.5);
    body["base"][1]["raw"]["er"] = json!(15.0);
    body["base"][1]["raw"]["outs"] = json!(90.0);
    let req: MatchupRequest = serde_json::from_value(body).unwrap();
    let a = serde_json::to_value(answer(&req, None).unwrap()).unwrap();
    assert_eq!(rows(&a)["era"], (fantasy::round(27.0 * 18.0 / 138.0, 4), fantasy::round(27.0 * 18.0 / 138.0, 4), 4.5));
    assert_eq!(a["categories"]["before"], json!({"wins": 2, "losses": 2, "ties": 0}));
}

#[test]
fn a_rate_is_counted_per_a_number_above_nothing() {
    for (field, bad) in [("per", json!(0.0)), ("per", json!(-27.0)), ("numerator", Value::Null)] {
        let mut body = baseball();
        body["categories"][2][field] = bad;
        let req: MatchupRequest = serde_json::from_value(body).unwrap();
        assert_eq!(answer(&req, None).unwrap_err().code, BAD);
    }
}

// ------------------------------------------------------------------ with an engine

struct Engine {
    nights: BTreeMap<String, Vec<NaiveDate>>,
    /// player -> (team, line per game, chance each night)
    players: HashMap<i64, (String, Line, f64)>,
}

fn line_of(v: &Value) -> Line {
    let mut l = [0.0; 12];
    for (i, k) in engine::model::LINE_KEYS.iter().enumerate() {
        l[i] = v[*k].as_f64().unwrap_or(0.0);
    }
    l
}

impl Source for Engine {
    fn known_from(&self) -> NaiveDate {
        day(0)
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.nights.keys().map(String::as_str).collect()
    }

    fn stats(&self) -> Vec<&'static str> {
        basketball::stats()
    }

    fn pricer(&self, scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Weighed { engine: self, weights: Weights::of(scoring) })
    }

    fn pools(&self) -> Vec<Vec<StatLine>> {
        vec![self.players.values().map(|p| stat_line(&p.1)).collect()]
    }

    fn line_on(&self, player_id: i64, _day: NaiveDate, _kind: usize) -> Option<NightLine> {
        let (_, line, chance) = self.players.get(&player_id)?;
        Some(NightLine { line: stat_line(line), chance: *chance })
    }
}

struct Weighed<'a> {
    engine: &'a Engine,
    weights: Weights,
}

impl Pricer for Weighed<'_> {
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        let (team, line, chance) = self.engine.players.get(&player_id)?.clone();
        let value = self.weights.value(&line, 30.0);
        Some(Projected {
            team: Some(team),
            on: Box::new(move |_| ByKind::only(Night { value, chance })),
            per_game: value,
        })
    }
}

fn engine() -> Engine {
    let nights = [
        ("SAS".to_string(), vec![day(2), day(4), day(6)]),
        ("BBB".to_string(), vec![day(3), day(5)]),
        ("CCC".to_string(), vec![day(2), day(3), day(5), day(6)]),
    ]
    .into_iter()
    .collect();
    // Wemby priced by the engine at a 90% chance; the others it doesn't carry
    let players = [(1641705, ("SAS".to_string(), line_of(&line_a()), 0.9))].into_iter().collect();
    Engine { nights, players }
}

#[test]
fn the_engines_nights_add_their_lines_times_the_chance() {
    let mut body = request(json!([]), json!([]));
    body["categories"].as_array_mut().unwrap().push(json!({"key": "dd"}));
    body["base"][0]["totals"]["dd"] = json!(2.0);
    body["base"][1]["totals"]["dd"] = json!(1.0);
    let req: MatchupRequest = serde_json::from_value(body).unwrap();
    let e = engine();
    let a = serde_json::to_value(answer(&req, Some(&e)).unwrap()).unwrap();
    assert_eq!(a["priced"], json!(1));
    let got = rows(&a);
    // points: 402 + 0.9 x 24 x 3 (Wemby, priced) + 15 x 2 (B, his stored line)
    assert!((got["pts"].0 - (402.0 + 0.9 * 24.0 * 3.0 + 30.0)).abs() < 1e-9, "{:?}", got["pts"]);
    // a double-double is the chance of one on each night he plays
    let dd = 2.0 + 3.0 * 0.9 * tens(&line_of(&line_a())).0;
    assert!((got["dd"].0 - fantasy::round(dd, 4)).abs() < 1e-9, "{:?} vs {dd}", got["dd"]);
    assert_eq!(got["dd"].2, 1.0, "the opponent's player has no double-double line");
    let chance = a["win_chance"]["before"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&chance));
}

#[test]
fn a_stat_the_engines_line_lacks_keeps_his_stored_line() {
    // offensive rebounds: the engine's line has none, so a priced night adds his stored 3 a game
    // times the chance he plays it, as an unpriced player adds his stored line
    let mut body = request(json!([]), json!([]));
    body["categories"].as_array_mut().unwrap().push(json!({"key": "oreb"}));
    body["base"][0]["totals"]["oreb"] = json!(10.0);
    body["base"][1]["totals"]["oreb"] = json!(12.0);
    body["you"][0]["line"]["oreb"] = json!(3.0);
    let req: MatchupRequest = serde_json::from_value(body).unwrap();
    let a = serde_json::to_value(answer(&req, Some(&engine())).unwrap()).unwrap();
    assert_eq!(a["priced"], json!(1));
    let got = rows(&a);
    assert!((got["oreb"].0 - (10.0 + 0.9 * 3.0 * 3.0)).abs() < 1e-9, "{:?}", got["oreb"]);
}

#[test]
fn the_streamer_list_orders_a_category_league_by_category_value() {
    // two free agents the engine prices: the big man is worth more in nine categories
    let mut e = engine();
    e.players.insert(
        10,
        ("CCC".into(), line_of(&json!({"pts": 12.0, "reb": 10.0, "blk": 2.0, "fgm": 5.0, "fga": 8.0})), 1.0),
    );
    e.players.insert(
        11,
        ("CCC".into(), line_of(&json!({"pts": 12.0, "reb": 2.0, "tov": 3.0, "fgm": 4.0, "fga": 12.0})), 1.0),
    );
    let body = json!({
        "mode": "week", "start": START, "today": "2026-12-16", "on_day": "2026-12-16",
        "weights": {}, "categories": nine(),
        "players": [
            {"espn_id": 911, "nba_id": 11, "game_days": [2, 3], "value": 30.0, "free_agent": true, "default_position": 1},
            {"espn_id": 910, "nba_id": 10, "game_days": [2, 3], "value": 20.0, "free_agent": true, "default_position": 5}
        ]
    });
    let req: StreamRequest = serde_json::from_value(body).unwrap();
    let a = stream::answer(&req, Some(&e)).unwrap();
    assert_eq!(a.priced, 2);
    assert_eq!(a.players[0].espn_id, 910, "{:?}", a.players);
    assert!(a.players[0].score > a.players[1].score);
    // without the engine the backend's stored values order it
    let a = stream::answer(&req, None).unwrap();
    assert_eq!(a.players[0].espn_id, 911);
}
