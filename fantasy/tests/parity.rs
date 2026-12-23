//! Parity with the backend's Python: each fixture in `tests/fixtures/` is a made-up league run
//! through `services/league_projection.project`, `league_values.price_league` and
//! `league_moves.move_test` (`gen_parity.py`), with the request and the per-night prices the Python
//! read. The port must give the same answer: every number the same within rounding, except what the
//! season's runs draw (odds, projected wins), which differs from numpy's draws only by noise.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use chrono::NaiveDate;
use fantasy::moves::{move_test, MoveIn};
use fantasy::price::{price, Night, Projected, Source, Weights};
use fantasy::projection::project;
use fantasy::request::LeagueRequest;
use fantasy::values::{final_matchup, price_league, window_range, WindowIn};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct FixturePlayer {
    team: String,
    value: f64,
    chance: BTreeMap<NaiveDate, f64>,
}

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
    let path = format!("{}/tests/fixtures/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).unwrap()).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

/// How far a number may differ from the Python's, by what it is.
fn tolerance(path: &str, key: &str) -> f64 {
    if path.contains("seed_odds") || key == "playoff_odds" || key == "title_odds" {
        0.03 // drawn: 10,000 runs, a different generator
    } else if key == "projected_wins" {
        0.2
    } else if key == "win_chance" {
        0.0011 // erf to 1.5e-7, rounded to 3 digits
    } else {
        1e-6
    }
}

/// The fields rounded to two decimals (`values.rs`): compared strictly, with no rounding flips.
const TWO_DECIMALS: [&str; 2] = ["games", "season_games"];

#[derive(Default)]
struct Diff {
    numbers: usize,
    /// Numbers one rounding step apart (sums in another order).
    flips: Vec<String>,
    failures: Vec<String>,
}

fn compare(py: &Value, rs: &Value, path: &str, key: &str, d: &mut Diff) {
    match (py, rs) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                match b.get(k) {
                    Some(w) => compare(v, w, &format!("{path}.{k}"), k, d),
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
                compare(v, w, &format!("{path}[{i}]"), key, d);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            d.numbers += 1;
            let (x, y) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            let gap = (x - y).abs();
            let tol = tolerance(path, key);
            if gap <= tol {
                return;
            }
            // a flip is one step in the first decimal of a one-decimal field, nothing between: never
            // on a count (an integer on either side) or a two-decimal field
            let one_decimal = a.is_f64() && b.is_f64() && !TWO_DECIMALS.contains(&key);
            if tol < 1e-3 && one_decimal && (gap - 0.1).abs() <= 1e-9 {
                d.flips.push(format!("{path}: python {x}, rust {y}"));
            } else {
                d.failures.push(format!("{path}: python {x}, rust {y}"));
            }
        }
        _ if py == rs => {}
        _ => d.failures.push(format!("{path}: python {py}, rust {rs}")),
    }
}

fn check(name: &str, d: Diff) {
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
    let started = std::time::Instant::now();
    let priced = price(&req, &source).unwrap();
    let projected = serde_json::to_value(project(&req, &priced, None)).unwrap();
    eprintln!("{name}: priced and projected in {:.1} ms", started.elapsed().as_secs_f64() * 1000.0);

    let mut d = Diff::default();
    compare(&fx["projection"], &projected, "projection", "", &mut d);
    check(&format!("{name} projection"), d);

    let final_m = final_matchup(req.regular_season_matchups, req.playoff_teams, req.rosters.len());
    for (key, case) in fx["values"].as_object().unwrap() {
        let w = &case["window"];
        let preset = (key != "None").then(|| key.clone());
        // the window as the desk sends it: a preset, or its first and last matchup
        let asked = match &preset {
            Some(k) => WindowIn { key: Some(k.clone()), first: None, last: None },
            None => WindowIn { key: None, first: Some(req.current_matchup + 1), last: Some(req.current_matchup + 2) },
        };
        let range = window_range(&asked, req.current_matchup, req.regular_season_matchups, final_m);
        if let Some(code) = case.get("error") {
            assert_eq!(range.unwrap_err().code, code.as_str().unwrap(), "{name} {key}");
            continue;
        }
        let (lo, hi) = range.unwrap();
        assert_eq!((Some(lo), Some(hi)), (w["first"].as_i64(), w["last"].as_i64()), "{name} {key} range");
        let mut d = Diff::default();
        let got = serde_json::to_value(price_league(&req, &priced, &asked).unwrap()).unwrap();
        compare(&case["result"], &got, &format!("values.{key}"), "", &mut d);
        check(&format!("{name} values {key}"), d);
    }

    for (i, case) in fx["moves"].as_array().unwrap().iter().enumerate() {
        let mv: MoveIn = serde_json::from_value(case["move"].clone()).unwrap();
        let got = move_test(&req, &priced, &mv);
        if let Some(code) = case.get("error") {
            assert_eq!(got.unwrap_err().code, code.as_str().unwrap(), "{name} move {i}");
            continue;
        }
        let mut d = Diff::default();
        let got = serde_json::to_value(got.unwrap()).unwrap();
        compare(&case["result"], &got, &format!("moves[{i}]"), "", &mut d);
        check(&format!("{name} move {i}"), d);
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
