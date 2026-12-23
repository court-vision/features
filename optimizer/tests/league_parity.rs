//! Parity of the league routes' line and trades (step 2b of "Facts in Python, processing in Rust")
//! with the backend's Python, on the fantasy crate's made-up leagues (`../fantasy/tests/fixtures/`,
//! written by its `gen_parity.py` from the backend's `league_moves.find_trades`,
//! `optimizer_client.line_request` and `streaming_line.matchup_line`). Each fixture carries the
//! league request and the per-night prices the Python read, so the engine's side is a table here.
//!
//! - The trade finder priced from the league must answer as `find_trades` did: every number the same
//!   within rounding.
//! - The streaming line's request built from the league must be the one Python built (every day's
//!   points and games), and its lines Python's.
//!
//! Run it on the release build (HiGHS's debug build is slow): `cargo test --release --test league_parity`.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use chrono::NaiveDate;
use fantasy::price::{price, Night, Projected, Source, Weights};
use fantasy::request::LeagueRequest;
use fantasy::values::WindowIn;
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{json, Value};

use optimizer::league_line::{line_request, LineIn};
use optimizer::league_trades::{find_trades, SearchIn};
use optimizer::stream_line::{check, matchup_line};

#[derive(Deserialize)]
struct FixturePlayer {
    team: String,
    value: f64,
    chance: BTreeMap<NaiveDate, f64>,
}

/// The engine's side of a fixture: each team's nights, and each projected player's value per game
/// and chance each night (`fantasy/tests/parity.rs` reads it the same way).
#[derive(Deserialize)]
struct FixtureSource {
    known_from: NaiveDate,
    nights: BTreeMap<String, Vec<NaiveDate>>,
    players: HashMap<i64, FixturePlayer>,
}

impl Source for FixtureSource {
    fn known_from(&self) -> NaiveDate {
        self.known_from
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.nights.keys().map(String::as_str).collect()
    }

    fn projected(&self, player_id: i64, _weights: &Weights) -> Option<Projected> {
        let p = self.players.get(&player_id)?;
        let (value, chance) = (p.value, p.chance.clone());
        Some(Projected {
            team: Some(p.team.clone()),
            on: Box::new(move |day| Night { value, chance: chance.get(&day).copied().unwrap_or(0.0) }),
            per_game: value,
        })
    }
}

fn load(name: &str) -> Value {
    let path = format!("{}/../fantasy/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).unwrap()).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

/// The trade finder's fields rounded to one decimal (`league_trades::player_row`, `rows`).
const TRADES_ROUNDED: &[&str] = &[
    "per_game",
    "season_value",
    "window_value",
    "gain",
    "gain_week",
    "you_gain",
    "them_gain",
    "you_gain_week",
    "them_gain_week",
];
/// A line's fields rounded to one decimal (`stream_line::round1`): not `games` or `low_games`.
const LINE_ROUNDED: &[&str] = &["base", "total", "gain", "line", "line_low", "worth"];

/// The field a path ends in: `a.trades[3].you_gain` -> `you_gain`, `m.worth[2][1]` -> `worth`.
fn field(path: &str) -> &str {
    let bare = path.trim_end_matches(|c: char| c.is_ascii_digit() || c == '[' || c == ']');
    bare.rsplit('.').next().unwrap_or(bare)
}

#[derive(Default)]
struct Diff {
    numbers: usize,
    /// Numbers one rounding step apart (sums in another order).
    flips: Vec<String>,
    failures: Vec<String>,
}

/// Every field of Python's answer in Rust's, numbers within `tol`. A field named in `rounded` (one
/// the answer rounds to one decimal) may be one rounding step off, 0.1 apart; any other field (a
/// request's numbers, a line's `games`) has no such leeway.
fn compare(py: &Value, rs: &Value, path: &str, tol: f64, rounded: &[&str], d: &mut Diff) {
    match (py, rs) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                match b.get(k) {
                    Some(w) => compare(v, w, &format!("{path}.{k}"), tol, rounded, d),
                    None => d.failures.push(format!("{path}.{k}: missing in Rust")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                d.failures.push(format!("{path}: {} items in Python, {} in Rust", a.len(), b.len()));
                return;
            }
            for (i, (v, w)) in a.iter().zip(b).enumerate() {
                compare(v, w, &format!("{path}[{i}]"), tol, rounded, d);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            d.numbers += 1;
            let (x, y) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            let gap = (x - y).abs();
            if gap <= tol * x.abs().max(1.0) {
                return;
            }
            if rounded.contains(&field(path)) && (gap - 0.1).abs() <= 1e-9 {
                d.flips.push(format!("{path}: python {x}, rust {y}"));
            } else {
                d.failures.push(format!("{path}: python {x}, rust {y}"));
            }
        }
        _ if py == rs => {}
        _ => d.failures.push(format!("{path}: python {py}, rust {rs}")),
    }
}

fn verdict(name: &str, d: Diff) {
    for f in d.failures.iter().take(25) {
        eprintln!("{name} FAIL {f}");
    }
    for f in d.flips.iter().take(10) {
        eprintln!("{name} flip {f}");
    }
    eprintln!("{name}: {} numbers, {} rounding flips, {} failures", d.numbers, d.flips.len(), d.failures.len());
    assert!(d.failures.is_empty(), "{name}: {} failures", d.failures.len());
    assert!(d.flips.len() * 500 <= d.numbers.max(500), "{name}: {} rounding flips of {}", d.flips.len(), d.numbers);
}

fn league(name: &str) {
    let fx = load(name);
    let req: LeagueRequest = serde_json::from_value(fx["request"].clone()).unwrap();
    let source: FixtureSource = serde_json::from_value(fx["source"].clone()).unwrap();
    let priced = price(&req, &source).unwrap();

    for (i, case) in fx["trades"].as_array().unwrap().iter().enumerate() {
        let w = &case["window"];
        let window = WindowIn { key: None, first: w["first"].as_i64(), last: w["last"].as_i64() };
        let mut search: SearchIn = serde_json::from_value(case["search"].clone()).unwrap();
        search.valued = optimizer::league_trades::VALUED;
        let started = std::time::Instant::now();
        let got = serde_json::to_value(find_trades(&req, &priced, &window, &search).unwrap()).unwrap();
        eprintln!(
            "{name} trades {i}: {} trades, {} valued, {:.1} ms",
            got["trades"].as_array().unwrap().len(),
            got["valued"],
            started.elapsed().as_secs_f64() * 1000.0
        );
        let mut d = Diff::default();
        compare(&case["result"], &got, &format!("trades[{i}]"), 1e-9, TRADES_ROUNDED, &mut d);
        verdict(&format!("{name} trades {i}"), d);
    }

    let line: LineIn = serde_json::from_value(fx["line"]["line"].clone()).unwrap();
    let (built, shown) = line_request(&req, &priced, &line).unwrap();
    check(&built).unwrap();
    assert_eq!(shown.len(), built.players.len());
    let mut d = Diff::default();
    compare(&fx["line"]["request"], &serde_json::to_value(&built).unwrap(), "line.request", 1e-12, &[], &mut d);
    verdict(&format!("{name} line request"), d);
    for (m, python) in fx["line"]["matchups"].as_array().unwrap().iter().enumerate() {
        let answer = serde_json::to_value(matchup_line(&built, m).unwrap()).unwrap();
        let mut d = Diff::default();
        compare(python, &answer, &format!("line.matchups[{m}]"), 1e-6, LINE_ROUNDED, &mut d);
        verdict(&format!("{name} line matchup {m}"), d);
    }
}

#[test]
fn league_a() {
    league("league_a");
}

#[test]
fn league_b() {
    league("league_b");
}

#[test]
fn league_c() {
    league("league_c");
}

#[test]
fn league_in_playoffs() {
    league("league_playoffs");
}

#[test]
fn only_a_rounded_field_may_be_one_rounding_step_off() {
    assert_eq!(field("t[0].trades[3].you_gain"), "you_gain");
    assert_eq!(field("line.matchups[0].worth[2][1]"), "worth");
    let mut d = Diff::default();
    let (py, rs) = (json!({"line": 5.6, "games": 5.6}), json!({"line": 5.7, "games": 5.7}));
    compare(&py, &rs, "m", 1e-6, LINE_ROUNDED, &mut d);
    assert_eq!(
        (d.flips, d.failures),
        (vec!["m.line: python 5.6, rust 5.7".to_string()], vec!["m.games: python 5.6, rust 5.7".to_string()])
    );
    let mut d = Diff::default();
    let (py, rs) = (json!({"low_games": 5.6, "w": 5.64}), json!({"low_games": 5.7, "w": 5.74}));
    compare(&py, &rs, "m", 1e-6, LINE_ROUNDED, &mut d);
    assert!(d.flips.is_empty());
    assert_eq!(d.failures.len(), 2);
}
