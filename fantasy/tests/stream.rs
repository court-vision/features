//! Parity with the backend's Python on the streamer list and the day's swap: each case in
//! `tests/fixtures/stream_lists.json.gz` (`gen_stream.py`) is a made-up matchup priced by
//! `StreamerService._price` on the prices the backend's `LivePrice` holds, ordered by what one pickup
//! is expected to score, and swapped by `suggest_transaction`. The port must give the same list in
//! the same order, the same figures, and the same pickup and drop.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use chrono::NaiveDate;
use fantasy::price::{Night, Projected, Source, Weights};
use fantasy::stream::{answer, season_prices, Mode, SeasonRequest, StreamRequest, BAD};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{json, Value};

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

fn cases() -> Vec<Value> {
    let path = format!("{}/tests/fixtures/stream_lists.json.gz", env!("CARGO_MANIFEST_DIR"));
    let mut s = String::new();
    GzDecoder::new(std::fs::File::open(&path).unwrap()).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

fn close(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

#[test]
fn every_list_and_swap_matches_the_backend() {
    let cases = cases();
    assert_eq!(cases.len(), 600);
    let (mut players, mut swaps) = (0, 0);
    for (n, case) in cases.iter().enumerate() {
        let req: StreamRequest = serde_json::from_value(case["request"].clone()).unwrap();
        let source: FixtureSource = serde_json::from_value(case["source"].clone()).unwrap();
        let got = serde_json::to_value(answer(&req, Some(&source)).unwrap()).unwrap();
        let want = &case["expect"];
        let (g, w) = (got["players"].as_array().unwrap(), want["players"].as_array().unwrap());
        assert_eq!(g.len(), w.len(), "case {n}");
        for (a, b) in g.iter().zip(w) {
            assert_eq!(a["espn_id"], b["espn_id"], "case {n}: the order");
            for key in ["projected", "live_week", "live_day", "score"] {
                assert!(close(&a[key], &b[key]), "case {n} player {}: {key} {} vs {}", a["espn_id"], a[key], b[key]);
            }
            let (av, bv) = (&a["live_values"], &b["live_values"]);
            assert_eq!(av.is_null(), bv.is_null(), "case {n}");
            if let (Some(x), Some(y)) = (av.as_array(), bv.as_array()) {
                assert!(x.len() == y.len() && x.iter().zip(y).all(|(p, q)| close(p, q)), "case {n}: live_values");
            }
            players += 1;
        }
        if req.swap.is_some() {
            let (a, b) = (&got["swap"], &want["swap"]);
            assert_eq!(a.is_null(), b.is_null(), "case {n}: swap {a} vs {b}");
            if !b.is_null() {
                for key in ["pickup", "drop", "drop_value", "drop_basis"] {
                    assert!(close(&a[key], &b[key]), "case {n}: swap {key} {} vs {}", a[key], b[key]);
                }
            }
            swaps += 1;
        }
    }
    assert!(players > 5_000 && swaps > 200, "{players} players, {swaps} swaps");
}

#[test]
fn every_board_s_season_prices_match_the_backend() {
    let (mut priced, mut unpriced) = (0, 0);
    for (n, case) in cases().iter().enumerate() {
        let req: SeasonRequest = serde_json::from_value(case["season"]["request"].clone()).unwrap();
        let source: FixtureSource = serde_json::from_value(case["source"].clone()).unwrap();
        let got = serde_json::to_value(season_prices(&req, Some(&source)).unwrap()).unwrap();
        let (g, w) = (got["players"].as_array().unwrap(), case["season"]["expect"].as_array().unwrap());
        assert_eq!(g.len(), w.len(), "case {n}");
        for (a, b) in g.iter().zip(w) {
            assert_eq!(a["nba_id"], b["nba_id"], "case {n}: the order");
            assert!(
                close(&a["per_game"], &b["per_game"]),
                "case {n} {}: {} vs {}",
                a["nba_id"],
                a["per_game"],
                b["per_game"]
            );
            if b["per_game"].is_null() {
                unpriced += 1;
            } else {
                priced += 1;
            }
        }
        assert_eq!(got["priced"], json!(w.iter().filter(|p| !p["per_game"].is_null()).count()), "case {n}");
    }
    assert!(priced > 10_000 && unpriced >= 1_200, "{priced} priced, {unpriced} not");
}

#[test]
fn a_board_s_season_prices_need_the_engine_and_one_ask_each() {
    let req: SeasonRequest =
        serde_json::from_value(json!({"today": "2026-12-15", "weights": {"pts": 1.0}, "players": [1641705, 2]}))
            .unwrap();
    let got = season_prices(&req, None).unwrap();
    assert!(got.priced == 0 && got.players.iter().map(|p| p.nba_id).eq([1641705, 2]));
    assert!(got.players.iter().all(|p| p.per_game.is_none()));
    let twice: SeasonRequest =
        serde_json::from_value(json!({"today": "2026-12-15", "weights": {"pts": 1.0}, "players": [1641705, 1641705]}))
            .unwrap();
    assert_eq!(season_prices(&twice, None).unwrap_err().code, BAD);
}

#[test]
fn a_board_s_players_are_priced_on_each_day_asked() {
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let jan = |d: u32| NaiveDate::from_ymd_opt(2027, 1, d).unwrap();
    let nights = vec![day(15), day(17), jan(5), jan(20)];
    let source = FixtureSource {
        known_from: day(15),
        nights: BTreeMap::from([("SAS".to_string(), nights.clone())]),
        players: HashMap::from([(
            1641705,
            FixturePlayer {
                team: "SAS".into(),
                value: 50.0,
                chance: nights.iter().map(|&d| (d, if d == day(17) { 0.5 } else { 0.9 })).collect(),
            },
        )]),
    };
    let ask = |days: Value| {
        let req: SeasonRequest = serde_json::from_value(json!({
            "today": "2026-12-15", "weights": {"pts": 1.0}, "players": [1641705, 2], "days": days,
        }))
        .unwrap();
        season_prices(&req, Some(&source))
    };
    // yesterday, tonight, an off night, a half chance, the reach's last day, past the reach
    let got = ask(json!(["2026-12-14", "2026-12-15", "2026-12-16", "2026-12-17", "2027-01-05", "2027-01-20"])).unwrap();
    assert_eq!(got.players[0].nights, Some(vec![None, Some(45.0), None, Some(25.0), Some(45.0), None]));
    assert_eq!(got.players[1].nights, None, "the engine doesn't price him");
    assert_eq!(got.players[0].per_game, Some(round2((45.0 + 25.0 + 45.0 + 45.0) / 4.0)));
    // without days the nights are left out of the answer
    let plain = serde_json::to_value(ask(json!([])).unwrap()).unwrap();
    assert!(plain["players"][0].get("nights").is_none());
    // no night left this season: unpriced, so no nights either, as the answer says of an unpriced player
    let after: SeasonRequest = serde_json::from_value(json!({
        "today": "2027-01-21", "weights": {"pts": 1.0}, "players": [1641705], "days": ["2027-01-21"],
    }))
    .unwrap();
    let done = season_prices(&after, Some(&source)).unwrap();
    assert_eq!((done.players[0].per_game, done.players[0].nights.clone(), done.priced), (None, None, 0));
    // days out of order, twice, or more than a matchup's
    assert_eq!(ask(json!(["2026-12-17", "2026-12-15"])).unwrap_err().code, BAD);
    assert_eq!(ask(json!(["2026-12-15", "2026-12-15"])).unwrap_err().code, BAD);
    let many: Vec<String> = (0..33).map(|i| (day(1) + chrono::Duration::days(i)).to_string()).collect();
    assert_eq!(ask(json!(many)).unwrap_err().code, BAD);
}

#[test]
fn the_reach_s_last_day_is_priced() {
    let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let jan = |d: u32| NaiveDate::from_ymd_opt(2027, 1, d).unwrap();
    let source = FixtureSource {
        known_from: day(15),
        nights: BTreeMap::from([("SAS".to_string(), vec![jan(5), jan(6)])]),
        players: HashMap::from([(
            7,
            FixturePlayer { team: "SAS".into(), value: 10.0, chance: BTreeMap::from([(jan(5), 1.0), (jan(6), 1.0)]) },
        )]),
    };
    let req: SeasonRequest = serde_json::from_value(json!({
        "today": "2026-12-15", "weights": {"pts": 1.0}, "players": [7], "days": ["2027-01-05", "2027-01-06"],
    }))
    .unwrap();
    // Dec 15 + 21 days is Jan 5
    assert_eq!(season_prices(&req, Some(&source)).unwrap().players[0].nights, Some(vec![Some(10.0), None]));
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn list(mode: &str, target: Option<i64>) -> Value {
    json!({
        "mode": mode, "start": "2026-12-14", "today": "2026-12-15", "on_day": "2026-12-15", "target_day": target,
        "weights": {"pts": 1.0},
        "players": [
            {"espn_id": 1, "nba_id": 1641705, "game_days": [1, 2], "value": 30.0, "free_agent": true},
            {"espn_id": 2, "nba_id": null, "game_days": [1, 3, 5], "value": 12.5, "free_agent": true},
            {"espn_id": 3, "nba_id": null, "game_days": [1], "value": null, "free_agent": false},
        ],
    })
}

#[test]
fn without_the_engine_every_player_counts_his_average() {
    let week: StreamRequest = serde_json::from_value(list("week", None)).unwrap();
    let got = answer(&week, None).unwrap();
    // Wemby's two games at 30 beat three at 12.5; one with no average counts nothing
    assert_eq!(got.players.iter().map(|p| (p.espn_id, p.score)).collect::<Vec<_>>(), [(1, 60.0), (2, 37.5), (3, 0.0)]);
    assert!(got.players.iter().all(|p| !p.projected && p.live_day.is_none()) && got.priced == 0);

    let day: StreamRequest = serde_json::from_value(list("daily", Some(1))).unwrap();
    assert_eq!(day.mode, Mode::Daily);
    // a back-to-back counts the next night too
    let got = answer(&day, None).unwrap();
    assert_eq!(got.players.iter().map(|p| (p.espn_id, p.score)).collect::<Vec<_>>(), [(1, 60.0), (2, 12.5), (3, 0.0)]);
}

#[test]
fn a_request_the_backend_never_sends_is_refused() {
    for (mode, target) in [("daily", None), ("daily", Some(2)), ("week", Some(1))] {
        let req: StreamRequest = serde_json::from_value(list(mode, target)).unwrap();
        assert_eq!(answer(&req, None).unwrap_err().code, BAD, "{mode} {target:?}");
    }
    let mut twice = list("week", None);
    twice["players"][1]["espn_id"] = json!(1);
    let req: StreamRequest = serde_json::from_value(twice).unwrap();
    assert_eq!(answer(&req, None).unwrap_err().code, BAD);
    let mut unordered = list("week", None);
    unordered["players"][1]["game_days"] = json!([3, 1]);
    let req: StreamRequest = serde_json::from_value(unordered).unwrap();
    assert_eq!(answer(&req, None).unwrap_err().code, BAD);
}
