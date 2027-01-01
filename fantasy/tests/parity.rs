//! Parity with the backend's Python: each fixture in `tests/fixtures/` is a made-up league run
//! through `services/league_projection.project`, `league_values.price_league` and
//! `league_moves.move_test` (`gen_parity.py`), with the request and the per-night prices the Python
//! read. The port must give the same answer: every number the same within rounding, except what the
//! season's runs draw (odds, projected wins), which differs from numpy's draws only by noise.

use fantasy::moves::{move_test, MoveIn};
use fantasy::price::price;
use fantasy::projection::{project, MatchupStatus};
use fantasy::request::LeagueRequest;
use fantasy::values::{final_matchup, price_league, window_range, WindowIn};
use serde_json::Value;

mod answers;
mod prices;

use answers::one;
use prices::FixtureSource;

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
    let fx: Value = one(&format!("{name}.json.gz"));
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

/// What the app's Team screen sets side by side comes to the same numbers as the benchmarks it stands beside.
#[test]
fn every_rosters_scores_are_what_its_benchmarks_are_of() {
    for name in ["league_a", "league_playoffs"] {
        let fx: Value = one(&format!("{name}.json.gz"));
        let req: LeagueRequest = serde_json::from_value(fx["request"].clone()).unwrap();
        let source: FixtureSource = serde_json::from_value(fx["source"].clone()).unwrap();
        let priced = price(&req, &source).unwrap();
        let projected = project(&req, &priced, None);
        let mine = req.mine.unwrap();
        // what ESPN says a team has in a matchup, to a tenth
        let had = |matchup: i64, team: i64| {
            let p = req.schedule.iter().find(|p| p.matchup == matchup && (p.home == team || p.away == Some(team)));
            let score = p.and_then(|p| if p.home == team { p.home_score } else { p.away_score });
            (score.unwrap_or(0.0) * 10.0).round() / 10.0
        };
        for m in &projected.matchups {
            let of = |team: i64| m.scores.iter().find(|s| s.league_team_id == team);
            let n = m.scores.len();
            assert_eq!(n, m.benchmark.teams, "{name} {}", m.matchup);
            assert_eq!(of(mine).map(|s| s.score), m.benchmark.you, "{name} {}", m.matchup);
            if let Some(opponent) = m.opponent_league_team_id {
                assert_eq!(of(opponent).map(|s| s.score), m.opponent_score, "{name} {}", m.matchup);
            }
            // a matchup the fixture has no scores of has no average either
            let average = (n > 0).then(|| m.scores.iter().map(|s| s.score).sum::<f64>() / n as f64);
            assert_eq!(average.is_some(), m.benchmark.average.is_some(), "{name} {}", m.matchup);
            let off = average.zip(m.benchmark.average).map_or(0.0, |(a, b)| (a - b).abs());
            assert!(off <= 0.11, "{name} {}: {average:?}", m.matchup);
            for s in &m.scores {
                match m.status {
                    MatchupStatus::Final => assert_eq!(s.so_far, s.score),
                    MatchupStatus::Current => assert_eq!(s.so_far, had(m.matchup, s.league_team_id), "{name}"),
                    MatchupStatus::Upcoming => assert_eq!(s.so_far, 0.0),
                }
            }
        }

        let whole = WindowIn { key: Some("rest_of_season".into()), first: None, last: None };
        let values = price_league(&req, &priced, &whole).unwrap();
        // your lineup's points, player by player down the roster and as one number
        let lineup = values.tracks.iter().find(|t| t.id == "lineup").unwrap().you;
        let players: f64 = values.lineup_tiers.iter().filter_map(|t| t.you).sum();
        assert!((lineup - players).abs() <= 0.06 * values.lineup_tiers.len() as f64, "{name}: {lineup}, {players}");
        assert!(values.lineup_tiers.windows(2).all(|t| t[0].average >= t[1].average || t[1].teams < t[0].teams));
    }
}

/// A trade tested on the app's Team screen has both sides' points in every matchup left, not only yours.
#[test]
fn a_trade_says_what_it_does_for_the_partner_in_each_matchup() {
    let fx: Value = one("league_a.json.gz");
    let req: LeagueRequest = serde_json::from_value(fx["request"].clone()).unwrap();
    let source: FixtureSource = serde_json::from_value(fx["source"].clone()).unwrap();
    let priced = price(&req, &source).unwrap();
    let projected = project(&req, &priced, None);
    let (mut trades, mut met) = (0, 0);
    for case in fx["moves"].as_array().unwrap() {
        let mv: MoveIn = serde_json::from_value(case["move"].clone()).unwrap();
        let Ok(tested) = move_test(&req, &priced, &mv) else { continue };
        let Some(partner) = tested.partner.map(|t| t.league_team_id) else {
            assert!(tested.matchups.iter().all(|m| m.before.partner.is_none() && m.after.partner.is_none()));
            continue;
        };
        trades += 1;
        for m in &tested.matchups {
            let whole = projected.matchups.iter().find(|p| p.matchup == m.matchup).unwrap();
            let score = whole.scores.iter().find(|s| s.league_team_id == partner).map(|s| s.score);
            assert_eq!(m.before.partner, score, "{}", m.matchup);
            assert_eq!(m.after.partner.is_some(), score.is_some(), "{}", m.matchup);
            if m.opponent_league_team_id == Some(partner) {
                met += 1;
                assert_eq!(m.before.partner, m.before.opponent_score, "{}", m.matchup);
                assert_eq!(m.after.partner, m.after.opponent_score, "{}", m.matchup);
            }
        }
        // somebody changed teams, so some week of theirs did too
        assert!(tested.matchups.iter().any(|m| m.before.partner != m.after.partner));
    }
    assert!(trades > 0 && met > 0, "{trades} trades, {met} against the partner");
}
