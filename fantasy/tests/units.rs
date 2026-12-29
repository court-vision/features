//! The pieces the parity fixtures don't pin down on their own.

use std::collections::{BTreeSet, HashMap};

use fantasy::odds::{bracket_order, simulate, Record, Season};
use fantasy::request::{check, LeagueRequest};
use fantasy::seat::lineup;
use fantasy::values::{rank_all, window_range, WindowIn};

fn slots(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn lineup_moves_a_flexible_player_to_seat_a_better_one() {
    // the best player fits C or UT and is seated first, at C; the centre only fits C, so the best
    // player must move to UT to make room (a first fit would leave the centre out)
    let seats: Vec<String> = ["C", "UT"].iter().map(|s| s.to_string()).collect();
    let flex = slots(&["C", "UT"]);
    let centre = slots(&["C"]);
    let players = [(40.0, &flex), (30.0, &centre), (10.0, &flex)];
    assert_eq!(lineup(&players, &seats), vec![Some(1), Some(0)]);
}

#[test]
fn lineup_leaves_a_seat_empty_when_nobody_fits() {
    let seats: Vec<String> = ["PG", "C"].iter().map(|s| s.to_string()).collect();
    let guard = slots(&["PG", "G"]);
    assert_eq!(lineup(&[(20.0, &guard), (25.0, &guard)], &seats), vec![Some(1), None]);
}

#[test]
fn bracket_keeps_the_top_two_apart() {
    assert_eq!(bracket_order(2), vec![1, 2]);
    assert_eq!(bracket_order(8), vec![1, 8, 4, 5, 2, 7, 3, 6]);
}

#[test]
fn equal_values_share_the_better_rank() {
    assert_eq!(rank_all(&[10.0, 30.0, 30.0, 5.0]), vec![3, 1, 1, 4]);
}

#[test]
fn windows() {
    let w = |key: Option<&str>, first: Option<i64>, last: Option<i64>| WindowIn {
        key: key.map(str::to_string),
        first,
        last,
    };
    // current 10, regular season 18, final 21
    assert_eq!(window_range(&w(None, None, None), 10, 18, 21).unwrap(), (10, 10));
    assert_eq!(window_range(&w(Some("to_playoffs"), None, None), 10, 18, 21).unwrap(), (10, 18));
    assert_eq!(window_range(&w(Some("playoffs"), None, None), 10, 18, 21).unwrap(), (19, 21));
    assert_eq!(window_range(&w(None, Some(8), Some(12)), 10, 18, 21).unwrap(), (10, 12));
    let code = |r: Result<(i64, i64), fantasy::Refused>| r.unwrap_err().code;
    assert_eq!(code(window_range(&w(None, Some(12), Some(11)), 10, 18, 21)), "LEAGUE_VALUES_BAD_WINDOW");
    assert_eq!(code(window_range(&w(None, Some(1), Some(22)), 10, 18, 21)), "LEAGUE_VALUES_BAD_WINDOW");
    assert_eq!(code(window_range(&w(Some("next_8"), None, None), 10, 18, 21)), "LEAGUE_VALUES_BAD_WINDOW");
    assert_eq!(code(window_range(&w(None, Some(3), Some(5)), 10, 18, 21)), "LEAGUE_VALUES_WINDOW_OVER");
    assert_eq!(code(window_range(&w(Some("playoffs"), None, None), 10, 18, 18)), "LEAGUE_VALUES_NO_PLAYOFFS");
}

fn season_odds(seed: u64, strong: f64) -> fantasy::odds::Odds {
    let ids = [1, 2, 3, 4];
    let records: HashMap<i64, Record> = ids.iter().map(|&t| (t, Record { wins: 2.0, points_for: 4000.0 })).collect();
    let games = [(5, 1, 2), (5, 3, 4), (6, 1, 3), (6, 2, 4)];
    let base = HashMap::new();
    let mut mean = HashMap::new();
    for &t in &ids {
        for m in 5..=8 {
            mean.insert((t, m), if t == 1 { strong } else { 1000.0 });
        }
    }
    let season = Season {
        team_ids: &ids,
        records: &records,
        games: &games,
        base: &base,
        mean: &mean,
        playoff_matchups: &[7, 8],
        playoff_teams: 4,
        typical_week: 1000.0,
        reseed: false,
        noise: sport::Sport::Nba.noise(),
    };
    simulate(&season, 4000, seed)
}

#[test]
fn the_same_seed_plays_the_same_season() {
    let a = season_odds(7, 1100.0);
    assert_eq!(a, season_odds(7, 1100.0));
    assert_ne!(a.title, season_odds(8, 1100.0).title);
    // every team makes a four-team field; the strong one wins it most often
    assert!(a.playoffs.values().all(|&p| (p - 1.0).abs() < 1e-12));
    let best = a.title.iter().max_by(|x, y| x.1.partial_cmp(y.1).unwrap()).unwrap();
    assert_eq!(*best.0, 1);
    let total: f64 = a.title.values().sum();
    assert!((total - 1.0).abs() < 1e-9);
}

#[test]
fn a_stronger_team_only_moves_what_it_touches() {
    // same seed, one team better: the draws are the same, so the others' odds shift only through it
    let before = season_odds(11, 1000.0);
    let after = season_odds(11, 1300.0);
    assert!(after.title[&1] > before.title[&1] + 0.2);
    assert!(after.wins[&1] > before.wins[&1]);
}

#[test]
fn check_refuses_what_the_backend_never_sends() {
    let base = serde_json::json!({
        "today": "2026-12-09", "weights": {"pts": 1.0, "min": 0.1},
        "weeks": [{"number": 1, "start": "2026-12-07", "days": 7}],
        "periods": {}, "current_matchup": 1, "regular_season_matchups": 1, "playoff_teams": 0,
        "roster_slots": {"UT": 1}, "standings": [], "schedule": [], "rosters": [], "free_agents": [],
        "seed": 1
    });
    let stats = basketball::stats();
    let req = |patch: serde_json::Value| {
        let mut v = base.clone();
        for (k, x) in patch.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value::<LeagueRequest>(v).unwrap()
    };
    assert!(check(&req(serde_json::json!({})), &stats).is_ok());
    let code = |r: LeagueRequest| check(&r, &stats).unwrap_err().code;
    assert_eq!(code(req(serde_json::json!({"weights": {"fpts": 1.0}}))), "LEAGUE_BAD_REQUEST");
    assert_eq!(code(req(serde_json::json!({"weeks": []}))), "LEAGUE_BAD_REQUEST");
    assert_eq!(code(req(serde_json::json!({"runs": 1_000_000}))), "LEAGUE_BAD_REQUEST");
    let twice = serde_json::json!([
        {"league_team_id": 1, "team_name": "A", "players": []},
        {"league_team_id": 1, "team_name": "B", "players": []}
    ]);
    assert_eq!(code(req(serde_json::json!({"rosters": twice}))), "LEAGUE_BAD_REQUEST");
    assert_eq!(code(req(serde_json::json!({"runs": 0}))), "LEAGUE_BAD_REQUEST");
    let teams: Vec<_> =
        (0..41).map(|i| serde_json::json!({"league_team_id": i, "team_name": "T", "players": []})).collect();
    assert_eq!(code(req(serde_json::json!({"rosters": teams}))), "LEAGUE_BAD_REQUEST");
    assert_eq!(code(req(serde_json::json!({"roster_slots": {"UT": 100_000}}))), "LEAGUE_BAD_REQUEST");
    let wraps = serde_json::json!({"UT": i64::MAX, "C": i64::MAX});
    assert_eq!(code(req(serde_json::json!({"roster_slots": wraps}))), "LEAGUE_BAD_REQUEST");
    let league_size = serde_json::json!({"PG": 1, "SG": 1, "G": 1, "F": 1, "C": 1, "UT": 3, "BE": 3, "IR": 3});
    assert!(check(&req(serde_json::json!({"roster_slots": league_size})), &stats).is_ok());
    assert_eq!(code(req(serde_json::json!({"regular_season_matchups": 1_000_000_000}))), "LEAGUE_BAD_REQUEST");
    let late = serde_json::json!([{"number": 1, "start": "+262142-12-31", "days": 2}]);
    assert_eq!(code(req(serde_json::json!({"weeks": late}))), "LEAGUE_BAD_REQUEST");
    let repeated = serde_json::json!([
        {"matchup": 1, "home": 1, "away": 2},
        {"matchup": 1, "home": 1, "away": 2}
    ]);
    assert_eq!(code(req(serde_json::json!({"schedule": repeated}))), "LEAGUE_BAD_REQUEST");
    let rematch = serde_json::json!([
        {"matchup": 1, "home": 1, "away": 2},
        {"matchup": 2, "home": 2, "away": 1}
    ]);
    assert!(check(&req(serde_json::json!({"schedule": rematch, "regular_season_matchups": 2})), &stats).is_ok());
}
