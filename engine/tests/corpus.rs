//! Parity with the data platform's live projection: every morning in `corpus/mornings.jsonl.gz` was
//! priced by the Python pipeline's own code (recorded by data-platform's
//! `scripts/dump_engine_corpus.py`), and the engine must store the same row for every player.
//!
//! A row matches when every field is the same, numbers compared as numbers (Postgres reads `0` and
//! `0.0` alike). Beside the rows, each player's unrounded expected games, minutes and line must be
//! the same float to the last bit.
//!
//! `cargo test --release --test corpus -- --nocapture` prints each morning's count and time.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::time::Instant;

use chrono::{NaiveDate, NaiveDateTime};
use flate2::read::GzDecoder;
use indexmap::IndexMap;
use serde_json::Value;

use engine::coefficients::Coefficients;
use engine::model::{Availability, BoxLine, Line, Prior};
use engine::notes::Note;
use engine::snapshot::{build, build_rows, Inputs};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");

fn gz(name: &str) -> String {
    let mut out = String::new();
    GzDecoder::new(std::fs::File::open(format!("{DIR}/{name}")).unwrap()).read_to_string(&mut out).unwrap();
    out
}

fn day(v: &Value) -> NaiveDate {
    v.as_str().unwrap().parse().unwrap()
}

fn opt_day(v: &Value) -> Option<NaiveDate> {
    v.as_str().map(|s| s.parse().unwrap())
}

fn opt_f64(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn line(values: &[Value]) -> Line {
    let mut out = [0.0; 12];
    for (k, v) in values.iter().enumerate() {
        out[k] = v.as_f64().unwrap();
    }
    out
}

struct Season {
    label: String,
    lines: Vec<BoxLine>,
    priors: HashMap<i64, Prior>,
    ages: HashMap<i64, f64>,
    games: Vec<(NaiveDate, String, String)>,
}

fn season(name: &str) -> Season {
    let doc: Value = serde_json::from_str(&gz(&format!("season_{name}.json.gz"))).unwrap();
    let lines = doc["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let l = l.as_array().unwrap();
            BoxLine {
                player_id: l[0].as_i64().unwrap(),
                team: l[1].as_str().unwrap().to_string(),
                game_id: l[2].as_str().unwrap().to_string(),
                game_date: day(&l[3]),
                minutes: l[4].as_f64().unwrap(),
                stats: line(&l[5..17]),
            }
        })
        .collect();
    let priors = doc["priors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let p = p.as_array().unwrap();
            let prior = Prior { minutes: p[1].as_f64().unwrap(), games: opt_f64(&p[2]), per_game: line(&p[3..15]) };
            (p[0].as_i64().unwrap(), prior)
        })
        .collect();
    let ages =
        doc["ages"].as_array().unwrap().iter().map(|a| (a[0].as_i64().unwrap(), a[1].as_f64().unwrap())).collect();
    let games = doc["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (day(&g[1]), g[2].as_str().unwrap().to_string(), g[3].as_str().unwrap().to_string()))
        .collect();
    Season { label: doc["season"].as_str().unwrap().to_string(), lines, priors, ages, games }
}

fn note(v: &Value) -> Note {
    Note {
        id: v["id"].as_i64().unwrap(),
        player_id: v["player_id"].as_i64().unwrap(),
        kind: v["kind"].as_str().unwrap().to_string(),
        written: v["written"].as_str().unwrap().parse::<NaiveDateTime>().unwrap(),
        review_date: day(&v["review_date"]),
        minutes: opt_f64(&v["minutes"]),
        usage: opt_f64(&v["usage"]),
        games: v["games"].as_i64(),
        return_date: opt_day(&v["return_date"]),
        until_date: opt_day(&v["until_date"]),
        depends_on: v["depends_on"].as_i64(),
    }
}

fn inputs(case: &Value, s: &Season) -> Inputs {
    let as_of = day(&case["as_of"]);
    let mut ahead: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (d, home, away) in &s.games {
        if *d >= as_of {
            ahead.entry(home.clone()).or_default().push(*d);
            ahead.entry(away.clone()).or_default().push(*d);
        }
    }
    let pairs = |key: &str| case[key].as_array().unwrap().iter().map(|p| (p[0].as_i64().unwrap(), &p[1]));
    Inputs {
        season: s.label.clone(),
        as_of,
        lines: s.lines.iter().filter(|l| l.game_date < as_of).cloned().collect(),
        ahead,
        priors: s.priors.clone(),
        prior_source: case["prior_source"].as_str().map(str::to_string),
        teams: pairs("teams").map(|(pid, t)| (pid, t.as_str().unwrap().to_string())).collect::<IndexMap<_, _>>(),
        ages: s.ages.clone(),
        known: pairs("known")
            .map(|(pid, a)| {
                let a = Availability {
                    out_next: a["out_next"].as_bool().unwrap(),
                    return_date: opt_day(&a["return_date"]),
                    out_for_season: a["out_for_season"].as_bool().unwrap(),
                    out_now: a["out_now"].as_bool().unwrap(),
                };
                (pid, a)
            })
            .collect(),
        notes: case["notes"].as_array().unwrap().iter().map(note).map(|n| (n.player_id, n)).collect(),
        analyst_notes: case["analyst_live"]
            .as_bool()
            .unwrap()
            .then(|| case["analyst_notes"].as_array().unwrap().iter().map(note).collect()),
        last_played: pairs("last_played")
            .map(|(pid, t)| (pid, t.as_str().unwrap().parse::<NaiveDateTime>().unwrap()))
            .collect(),
    }
}

/// The same JSON, numbers compared as numbers.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// The first place two rows differ, for the report.
fn first_difference(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (p, q) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if let Some(d) = first_difference(&format!("{path}.{k}"), p, q) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(i, (p, q))| first_difference(&format!("{path}[{i}]"), p, q))
        }
        _ if same(a, b) => None,
        _ => Some(format!("{path}: python {a} rust {b}")),
    }
}

#[test]
fn every_player_matches_on_every_morning() {
    let docs: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{DIR}/coefficients.json")).unwrap()).unwrap();
    let coeffs: HashMap<String, Coefficients> = docs
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, doc)| (name.clone(), Coefficients::from_json(doc).unwrap()))
        .collect();
    let mut seasons: HashMap<String, Season> = HashMap::new();

    let (mut mornings, mut players, mut differ) = (0, 0, 0);
    let mut report: Vec<String> = Vec::new();
    for raw in BufReader::new(gz("mornings.jsonl.gz").as_bytes()).lines() {
        let case: Value = serde_json::from_str(&raw.unwrap()).unwrap();
        let name = case["name"].as_str().unwrap();
        let s = seasons.entry(case["season"].as_str().unwrap().to_string()).or_insert_with_key(|k| season(k));
        let coeffs = &coeffs[case["coefficients"].as_str().unwrap()];
        let inputs = inputs(&case, s);

        let started = Instant::now();
        let built = build(&inputs, coeffs);
        let rows = build_rows(&inputs, &built, coeffs);
        let took = started.elapsed();

        let expected = case["expected"].as_array().unwrap();
        let want: Vec<i64> = expected.iter().map(|e| e["row"]["player"].as_i64().unwrap()).collect();
        let got: Vec<i64> = rows.iter().map(|r| r.player).collect();
        assert_eq!(want, got, "{name}: not the same players in the same order");

        let mut here = 0;
        for (e, row) in expected.iter().zip(&rows) {
            let ours = serde_json::to_value(row).unwrap();
            let p = &built.projections[&row.player];
            let exact = &e["exact"];
            // to the bit, so a -0.0 against a 0.0 counts
            let bit = |v: &serde_json::Value, x: f64| v.as_f64().map(f64::to_bits) == Some(x.to_bits());
            let bits = bit(&exact["games"], p.games)
                && bit(&exact["minutes"], p.minutes)
                && exact["per_game"].as_array().unwrap().iter().zip(p.per_game).all(|(v, x)| bit(v, x));
            if !same(&e["row"], &ours) || !bits {
                here += 1;
                if report.len() < 20 {
                    let why = first_difference("row", &e["row"], &ours).unwrap_or_else(|| {
                        format!(
                            "unrounded: python games {} minutes {} per_game {}; rust games {} minutes {} per_game {:?}",
                            exact["games"], exact["minutes"], exact["per_game"], p.games, p.minutes, p.per_game
                        )
                    });
                    report.push(format!("{name} player {}: {why}", row.player));
                }
            }
        }
        println!("{name}: {} players, {here} differ, built in {:.1} ms", rows.len(), took.as_secs_f64() * 1e3);
        mornings += 1;
        players += rows.len();
        differ += here;
    }
    println!("{mornings} mornings, {players} player snapshots, {differ} differ");
    for line in &report {
        println!("  {line}");
    }
    assert!(mornings > 0, "the corpus is empty");
    assert_eq!(differ, 0, "{differ} of {players} player snapshots differ from the Python's");
}
