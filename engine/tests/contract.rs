//! The contract's answers on a small hand-made morning: two teams, four nights played, four ahead.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};
use indexmap::IndexMap;
use serde_json::{json, Value};

use engine::coefficients::Coefficients;
use engine::contract::{
    changes, explain, lines, priced_on, state_info, ChangeKind, Game, LinesRequest, PlayerLines, State, View,
};
use engine::model::{Availability, BoxLine, Prior};
use engine::notes::Note;
use engine::opponent::Opponent;
use engine::snapshot::{build, Inputs};

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn coefficients() -> Coefficients {
    let docs: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/coefficients.json")).unwrap(),
    )
    .unwrap();
    Coefficients::from_json(&docs["live"]).unwrap()
}

/// (day, home, away): four nights played, four ahead from Dec 6.
fn schedule() -> Vec<(NaiveDate, String, String)> {
    ["2026-12-01", "2026-12-02", "2026-12-03", "2026-12-04", "2026-12-06", "2026-12-08", "2026-12-10", "2026-12-12"]
        .iter()
        .enumerate()
        .map(|(i, day)| {
            let (h, a) = if i % 2 == 0 { ("SAS", "OKC") } else { ("OKC", "SAS") };
            (d(day), h.to_string(), a.to_string())
        })
        .collect()
}

fn line(player_id: i64, team: &str, n: usize, day: NaiveDate, minutes: f64, pts: f64) -> BoxLine {
    // pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta
    let stats = [pts, 10.0, 3.0, 1.0, 3.0, 3.0, pts / 2.5, pts / 1.25, 2.0, 6.0, 4.0, 5.0];
    BoxLine { player_id, team: team.to_string(), game_id: format!("00226{n:05}"), game_date: day, minutes, stats }
}

fn prior(minutes: f64, pts: f64) -> Prior {
    Prior { minutes, games: Some(70.0), per_game: [pts, 9.0, 3.0, 1.0, 2.5, 3.0, 9.0, 19.0, 2.0, 6.0, 4.0, 5.0] }
}

fn inputs(known: HashMap<i64, Availability>) -> Inputs {
    let as_of = d("2026-12-06");
    let mut lines = Vec::new();
    for (n, (day, _, _)) in schedule().iter().take(4).enumerate() {
        lines.push(line(1, "SAS", n, *day, 34.0, 26.0)); // the example player
        lines.push(line(2, "SAS", n, *day, 22.0, 9.0));
        lines.push(line(3, "OKC", n, *day, 33.0, 30.0));
        lines.push(line(4, "OKC", n, *day, 24.0, 11.0));
    }
    let mut ahead: HashMap<String, Vec<NaiveDate>> = HashMap::new();
    for (day, home, away) in schedule().into_iter().filter(|(day, _, _)| *day >= as_of) {
        ahead.entry(home).or_default().push(day);
        ahead.entry(away).or_default().push(day);
    }
    Inputs {
        season: "2026-27".to_string(),
        as_of,
        lines,
        finished: HashSet::new(),
        ahead,
        games: schedule(),
        priors: [(1, prior(33.0, 25.0)), (3, prior(34.0, 31.0)), (5, prior(18.0, 7.0))].into_iter().collect(),
        prior_source: Some("cv".to_string()),
        teams: [(5, "SAS".to_string())].into_iter().collect::<IndexMap<_, _>>(),
        ages: HashMap::from([(1, 22.9)]),
        positions: HashMap::new(),
        known,
        notes: HashMap::new(),
        analyst_notes: None,
        last_played: HashMap::new(),
        statuses: HashMap::new(),
        status_table: None,
        words: HashMap::new(),
    }
}

fn state(version: u64, known: HashMap<i64, Availability>) -> State {
    state_on(version, known, &coefficients())
}

/// The coefficients with near rates that halve every two days, and with none.
fn near_rates(half_life: f64) -> Coefficients {
    let mut coeffs = coefficients();
    coeffs.development = HashMap::from([("u24".to_string(), 0.04)]);
    coeffs.near_development = HashMap::from([("u24".to_string(), 0.0)]);
    coeffs.near_level_minutes = 0.0;
    coeffs.near_rates_half_life = half_life;
    coeffs
}

fn state_on(version: u64, known: HashMap<i64, Availability>, coeffs: &Coefficients) -> State {
    state_from(version, &inputs(known), coeffs)
}

fn state_from(version: u64, inputs: &Inputs, coeffs: &Coefficients) -> State {
    let built = build(inputs, coeffs);
    let at = NaiveDateTime::new(d("2026-12-06"), chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    State::new(version, at, inputs, built, coeffs, &schedule())
}

/// The same morning with `games` for the season's.
fn on_schedule(version: u64, at: NaiveDateTime, games: &[Game]) -> State {
    let (inputs, coeffs) = (Inputs { games: games.to_vec(), ..inputs(HashMap::new()) }, coefficients());
    State::new(version, at, &inputs, build(&inputs, &coeffs), &coeffs, games)
}

fn request(players: Vec<i64>, weights: Option<BTreeMap<String, f64>>) -> LinesRequest {
    LinesRequest { players, start: d("2026-12-06"), end: d("2026-12-10"), weights, view: View::Projection, owed: false }
}

#[test]
fn a_line_each_night_in_the_range_with_the_chance_apart() {
    let s = state(1, HashMap::from([(3, Availability { out_next: true, ..Default::default() })]));
    let answer = lines(&s, &request(vec![1, 3, 99], None)).unwrap();
    assert_eq!(answer.state.version, 1);

    let wemby = &answer.players[0];
    assert_eq!(wemby.team.as_deref(), Some("SAS"));
    assert_eq!(
        wemby.nights.iter().map(|n| n.date).collect::<Vec<_>>(),
        [d("2026-12-06"), d("2026-12-08"), d("2026-12-10")]
    );
    assert_eq!(wemby.nights[0].opponent.as_deref(), Some("OKC"));
    let window = wemby.window.as_ref().unwrap();
    assert_eq!(window.team_games, 3);
    let games: f64 = wemby.nights.iter().map(|n| n.chance).sum();
    assert!((window.games - games).abs() < 1e-12);
    for night in &wemby.nights {
        let (line, expected) = (night.line.unwrap(), night.expected_line.unwrap());
        assert!((expected.pts - line.pts * night.chance).abs() < 1e-12);
        assert!(night.value.is_none() && night.status.is_none());
    }
    let summed: f64 = wemby.nights.iter().map(|n| n.expected_line.unwrap().reb).sum();
    assert!((window.line.unwrap().reb - summed).abs() < 1e-9);

    // ruled out of the next game: no chance that night, and the status says why
    let out = &answer.players[1];
    assert_eq!(out.nights[0].chance, 0.0);
    assert_eq!(out.nights[0].status.as_deref(), Some("out"));
    assert!(out.nights[1].chance > 0.3 && out.nights[1].status.is_none());

    // never guessed
    assert_eq!(answer.players[2].player_id, 99);
    assert!(answer.players[2].absent.is_some() && answer.players[2].window.is_none());
}

#[test]
fn a_cup_final_night_is_priced_though_the_projection_leaves_it_out() {
    let coeffs = coefficients();
    let inputs = inputs(HashMap::new());
    let built = build(&inputs, &coeffs);
    let at = NaiveDateTime::new(d("2026-12-06"), chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    // the schedule the nights are priced on carries a game the model's `ahead` does not
    let mut games = schedule();
    games.push((d("2026-12-09"), "SAS".to_string(), "NYK".to_string()));
    let s = State::new(1, at, &inputs, built, &coeffs, &games);
    let answer = lines(&s, &request(vec![1], None)).unwrap();
    let wemby = &answer.players[0];
    assert_eq!(
        wemby.nights.iter().map(|n| n.date).collect::<Vec<_>>(),
        [d("2026-12-06"), d("2026-12-08"), d("2026-12-09"), d("2026-12-10")]
    );
    let (cup, before) = (&wemby.nights[2], &wemby.nights[1]);
    assert_eq!(cup.opponent.as_deref(), Some("NYK"));
    // priced on the run it falls in, at what he does per minute that day
    assert_eq!((cup.chance, cup.minutes), (before.chance, before.minutes));
    assert_eq!(cup.line.unwrap().to_line(), priced_on(&s.rows[&1], cup.date).line);
    assert_eq!(wemby.window.as_ref().unwrap().team_games, 4);

    // the same morning without that night: his projection is the same, his served nights are not
    let plain = state(2, HashMap::new());
    let moved = changes(&plain, &s);
    assert!(moved.players.iter().any(|c| c.player_id == 1 && c.kind == ChangeKind::Moved));
    assert!(!moved.players.iter().any(|c| c.player_id == 3), "OKC plays no Cup night");

    // the same nights and projection, but the Cup night priced off another run: still a move
    let mut repriced = s.clone();
    repriced.version = 3;
    for run in &mut repriced.rows.get_mut(&1).unwrap().raw.timeline {
        run.3 = 0.5;
    }
    let moved = changes(&s, &repriced);
    assert!(moved.players.iter().any(|c| c.player_id == 1 && c.kind == ChangeKind::Moved));
    assert!(changes(&s, &s).players.is_empty());
}

#[test]
fn a_return_date_holds_only_a_player_who_is_out() {
    let back = Some(d("2026-12-10"));
    let s = state(
        1,
        HashMap::from([
            // playing: the model does not hold him to the date, and neither does the status
            (1, Availability { return_date: back, ..Default::default() }),
            // out: nothing before the date, and the status says so
            (3, Availability { return_date: back, out_now: true, ..Default::default() }),
        ]),
    );
    let answer = lines(&s, &request(vec![1, 3], None)).unwrap();
    for night in &answer.players[0].nights {
        assert!(night.chance > 0.0 && night.status.is_none(), "{night:?}");
    }
    let out = &answer.players[1].nights;
    for night in &out[..2] {
        assert_eq!((night.chance, night.status.as_deref()), (0.0, Some("out")));
    }
    assert!(out[2].date == d("2026-12-10") && out[2].chance > 0.0 && out[2].status.is_none());
}

#[test]
fn a_prior_weight_of_zero_is_refused() {
    let mut docs: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/coefficients.json")).unwrap(),
    )
    .unwrap();
    docs["live"]["prior_weights"]["fg3"] = json!(0.0);
    assert!(Coefficients::from_json(&docs["live"]).unwrap_err().contains("fg3"));
}

#[test]
fn weights_give_a_value_in_place_of_the_line() {
    let s = state(1, HashMap::new());
    let weights = BTreeMap::from([("pts".to_string(), 1.0), ("reb".to_string(), 1.2)]);
    let plain = lines(&s, &request(vec![1], None)).unwrap();
    let weighted = lines(&s, &request(vec![1], Some(weights))).unwrap();
    for (p, w) in plain.players[0].nights.iter().zip(&weighted.players[0].nights) {
        let line = p.line.unwrap();
        assert!((w.value.unwrap() - (line.pts + 1.2 * line.reb)).abs() < 1e-9);
        assert!((w.expected_value.unwrap() - w.value.unwrap() * w.chance).abs() < 1e-12);
        assert!(w.line.is_none() && w.expected_line.is_none());
    }
    let window = weighted.players[0].window.as_ref().unwrap();
    assert!(window.line.is_none() && window.value.is_some());
}

#[test]
fn refuses_what_it_cannot_answer() {
    let s = state(1, HashMap::new());
    let bad = BTreeMap::from([("fpts".to_string(), 1.0)]);
    assert!(lines(&s, &request(vec![1], Some(bad))).unwrap_err().reason.contains("no stat named fpts"));
    let mut backwards = request(vec![1], None);
    backwards.end = d("2026-12-01");
    assert!(lines(&s, &backwards).is_err());
    let mut recent = request(vec![1], None);
    recent.view = View::RecentForm;
    assert!(lines(&s, &recent).is_err());
    let too_many = request(vec![1; engine::contract::MAX_PLAYERS + 1], None);
    assert!(lines(&s, &too_many).unwrap_err().reason.contains("at most"));
    assert!(lines(&s, &request(vec![1; engine::contract::MAX_PLAYERS], None)).is_ok());
}

#[test]
fn field_names_on_the_wire() {
    let s = state(7, HashMap::new());
    let request: LinesRequest = serde_json::from_value(json!({
        "players": [1], "start": "2026-12-06", "end": "2026-12-06", "weights": {"pts": 1.0}
    }))
    .unwrap();
    assert_eq!(request.view, View::Projection);
    let answer = serde_json::to_value(lines(&s, &request).unwrap()).unwrap();
    assert_eq!(answer["state"]["version"], 7);
    let night = &answer["players"][0]["nights"][0];
    for key in ["date", "opponent", "status", "chance", "minutes", "value", "expected_value"] {
        assert!(night.get(key).is_some(), "{key} missing from {night}");
    }
    assert!(night.get("line").is_none());
    assert_eq!(answer["players"][0]["window"]["team_games"], 1);
}

#[test]
fn explain_reads_the_parts() {
    let s = state(1, HashMap::new());
    let e = explain(&s, 1).unwrap();
    let p = &s.projections[&1];
    assert_eq!(e.skill.games_played, 4);
    assert_eq!(e.skill.season_minutes, Some(34.0));
    assert_eq!(e.role.minutes, p.minutes);
    assert_eq!((e.role.recent_minutes, e.role.recent_next), (Some(34.0), Some(34.0)));
    assert_eq!(e.games.expected, p.games);
    assert_eq!(e.games.team_games_left, 4);
    assert!(explain(&s, 99).is_none());

    // a projected player still waiting for his first game
    let waiting = explain(&s, 5).unwrap();
    assert!(waiting.games.not_yet_played);
    assert_eq!(waiting.skill.prior_minutes, Some(18.0));
    assert_eq!((waiting.role.recent_minutes, waiting.role.recent_next), (None, None));
    // a player whose minutes just grew: his next game leans on the newest ones
    let mut grown = inputs(HashMap::new());
    for (line, minutes) in grown.lines.iter_mut().filter(|l| l.player_id == 2).zip([12.0, 12.0, 12.0, 24.0]) {
        line.minutes = minutes;
    }
    let mut coeffs = coefficients();
    (coeffs.near_memory, coeffs.near_memory_half_life, coeffs.near_memory_regular) = (Some(1.0), 20.0, None);
    let role = explain(&state_from(1, &grown, &coeffs), 2).unwrap().role;
    // the newest game's 24 minutes at a weight of 1, the ones before it at 1/2, 1/4 and 1/8
    assert_eq!(role.recent_next, Some(18.4));
    assert!(role.recent_minutes.unwrap() < 17.0, "{:?}", role.recent_minutes);
    // his first game will be short of the projection's minutes, and a player who never sat out is short of none
    assert!(waiting.role.short_next > 0.2 && e.role.short_next == 0.0);
    // unless a note says the minutes: they stand as they are
    let mut inputs = inputs(HashMap::new());
    let written = NaiveDateTime::new(d("2026-12-05"), chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap());
    inputs.notes = HashMap::from([(
        5,
        Note {
            id: 9,
            player_id: 5,
            kind: "role".to_string(),
            written,
            review_date: d("2026-12-31"),
            minutes: Some(20.0),
            usage: None,
            games: None,
            return_date: None,
            until_date: None,
            depends_on: None,
        },
    )]);
    let coeffs = coefficients();
    let built = build(&inputs, &coeffs);
    let noted = explain(&State::new(2, written, &inputs, built, &coeffs, &schedule()), 5).unwrap();
    assert_eq!(noted.role.short_next, 0.0);
}

#[test]
fn a_game_is_priced_on_what_he_does_now_and_a_later_one_on_the_season() {
    let s = state_on(1, HashMap::new(), &near_rates(2.0));
    let p = &s.projections[&1];
    let near = p.near.as_ref().unwrap();
    assert_eq!(p.rates_on(d("2026-12-06")), near.rates);
    // two days on, half of the way back to the season's; far ahead, all of it
    let (halfway, far) = (p.rates_on(d("2026-12-08")), p.rates_on(d("2027-04-10")));
    for k in 0..12 {
        assert!((halfway[k] - (near.rates[k] + p.rates[k]) / 2.0).abs() < 1e-12);
        assert!((far[k] - p.rates[k]).abs() < 1e-12);
    }

    // the league has rebounded more than projected, and he is young: tonight's line has the first
    // and not the second
    assert!(near.rates[1] > p.rates[1] / 1.04);

    // the stored row prices the same nights, and so does the contract
    let row = &s.rows[&1];
    let stored = row.raw.near.as_ref().unwrap();
    assert_eq!(stored.half_life_days, 2.0);
    let answer = lines(&s, &request(vec![1], None)).unwrap();
    for (game, night) in p.games_ahead.iter().zip(&answer.players[0].nights) {
        let (want, stored) = (p.game_line(game), priced_on(row, game.day).line);
        assert_eq!(night.line.unwrap().to_line(), stored);
        for k in 0..12 {
            assert!((stored[k] - want[k]).abs() < 0.1, "{k}: {} is not {}", stored[k], want[k]);
        }
    }
    let raw = serde_json::to_value(&row.raw).unwrap();
    assert_eq!(raw["near"]["half_life_days"], 2.0);
    assert_eq!(raw["near"]["rates"].as_object().unwrap().len(), 12);
    let skill = explain(&s, 1).unwrap().skill;
    assert_eq!(skill.near_rates.unwrap().to_line(), near.rates);
    assert_eq!(skill.rates.to_line(), p.rates);

    // without them every game reads the season's, and the row says nothing of them
    let s = state_on(1, HashMap::new(), &near_rates(0.0));
    let p = &s.projections[&1];
    assert!(p.near.is_none() && explain(&s, 1).unwrap().skill.near_rates.is_none());
    assert_eq!(p.rates_on(d("2026-12-06")), p.rates);
    assert!(serde_json::to_value(&s.rows[&1].raw).unwrap().get("near").is_none());
}

#[test]
fn a_change_in_what_he_does_now_is_a_change() {
    let before = state_on(1, HashMap::new(), &near_rates(7.0));
    let mut after = before.clone();
    after.version = 2;
    after.projections.get_mut(&1).unwrap().near.as_mut().unwrap().rates[1] *= 1.05;
    let moved = changes(&before, &after);
    assert_eq!(moved.players.iter().map(|c| (c.player_id, c.kind)).collect::<Vec<_>>(), [(1, ChangeKind::Moved)]);
}

#[test]
fn state_and_changes() {
    let before = state(1, HashMap::new());
    let after = state(2, HashMap::from([(1, Availability { out_next: true, ..Default::default() })]));
    let info = state_info(&after);
    assert_eq!((info.version, info.players, info.absences), (2, 5, 1));
    assert_eq!(info.newest_box_score, Some(d("2026-12-04")));

    let moved = changes(&before, &after);
    assert_eq!((moved.from.version, moved.to.version), (1, 2));
    let wemby = moved.players.iter().find(|c| c.player_id == 1).unwrap();
    assert_eq!(wemby.kind, ChangeKind::Moved);
    assert!(wemby.games[1].unwrap() < wemby.games[0].unwrap());
    // his minutes go to a teammate
    assert!(moved.players.iter().any(|c| c.player_id == 2 && c.kind == ChangeKind::Moved));
    // nothing moved for the other team's players unless their team's regulars did
    assert!(changes(&before, &before).players.is_empty());
}

#[test]
fn changes_see_a_rescheduled_night_with_the_same_totals() {
    let before = state(1, HashMap::new());
    let mut after = before.clone();
    after.version = 2;
    let wemby = after.projections.get_mut(&1).unwrap();
    // a game moved a day later: same chance, same minutes, same totals
    let last = wemby.games_ahead.last_mut().unwrap();
    last.day = last.day.succ_opt().unwrap();
    let moved = changes(&before, &after);
    let change = moved.players.iter().find(|c| c.player_id == 1).unwrap();
    assert_eq!(change.kind, ChangeKind::Moved);
    assert_eq!(change.games[0], change.games[1]);
    assert_eq!(change.minutes[0], change.minutes[1]);
    assert_eq!(moved.players.len(), 1);

    // chance passed from one night to another
    let mut after = before.clone();
    let wemby = after.projections.get_mut(&1).unwrap();
    wemby.games_ahead[0].chance -= 0.25;
    wemby.games_ahead[1].chance += 0.25;
    assert!(changes(&before, &after).players.iter().any(|c| c.player_id == 1 && c.kind == ChangeKind::Moved));

    // a night since played moves his average minutes, but nothing ahead changed
    let mut after = before.clone();
    after.as_of = before.as_of.succ_opt().unwrap();
    let wemby = after.projections.get_mut(&1).unwrap();
    wemby.games_ahead.remove(0);
    wemby.minutes += 3.0;
    wemby.per_game = wemby.per_game.map(|v| v * 1.1);
    assert!(changes(&before, &after).players.is_empty());
}

#[test]
fn a_game_added_after_the_build_is_served_on_the_morning_rows() {
    let morning = state(1, HashMap::new());
    assert!(morning.schedule_changes(&schedule()).is_empty());

    // a Cup game written to the schedule after the build: SAS plays NYK on Dec 9
    let mut games = schedule();
    games.push((d("2026-12-09"), "SAS".to_string(), "NYK".to_string()));
    assert_eq!(morning.schedule_changes(&games), ["NYK", "SAS"]);
    let at = NaiveDateTime::new(d("2026-12-06"), chrono::NaiveTime::from_hms_opt(14, 0, 0).unwrap());
    let later = on_schedule(2, at, &games);
    assert!(later.schedule_changes(&games).is_empty());
    // the morning's projections and rows, untouched
    assert_eq!(format!("{:?}", later.projections), format!("{:?}", morning.projections));
    assert_eq!(later.rows, morning.rows);
    assert_eq!((later.as_of, later.version, later.built_at), (morning.as_of, 2, at));

    let wemby = &lines(&later, &request(vec![1], None)).unwrap().players[0];
    assert_eq!(
        wemby.nights.iter().map(|n| n.date).collect::<Vec<_>>(),
        [d("2026-12-06"), d("2026-12-08"), d("2026-12-09"), d("2026-12-10")]
    );
    // priced on the run it falls in, at what he does per minute that day
    let (added, before) = (&wemby.nights[2], &wemby.nights[1]);
    assert_eq!(added.opponent.as_deref(), Some("NYK"));
    assert_eq!((added.chance, added.minutes), (before.chance, before.minutes));
    assert_eq!(added.line.unwrap().to_line(), priced_on(&later.rows[&1], added.date).line);

    // a caller asking what moved hears about SAS's players only
    let moved = changes(&morning, &later);
    assert!(moved.players.iter().any(|c| c.player_id == 1 && c.kind == ChangeKind::Moved));
    assert!(!moved.players.iter().any(|c| c.player_id == 3), "OKC's nights are the same");

    // the same nights against another opponent: SAS plays NYK on Dec 8 in place of OKC
    let swapped: Vec<_> = schedule()
        .into_iter()
        .map(
            |(day, h, a)| {
                if day == d("2026-12-08") {
                    (day, "SAS".to_string(), "NYK".to_string())
                } else {
                    (day, h, a)
                }
            },
        )
        .collect();
    assert_eq!(morning.schedule_changes(&swapped), ["NYK", "OKC", "SAS"]);
    let faced = on_schedule(3, at, &swapped);
    assert_eq!(faced.nights["SAS"], morning.nights["SAS"]);
    let moved = changes(&morning, &faced);
    assert!(
        moved.players.iter().any(|c| c.player_id == 1 && c.kind == ChangeKind::Moved),
        "his Dec 8 opponent changed"
    );
    assert!(moved.players.iter().any(|c| c.player_id == 3 && c.kind == ChangeKind::Moved), "OKC lost a night");

    // a game dropped: the night goes, and OKC is named too
    let dropped: Vec<_> = schedule().into_iter().filter(|(day, _, _)| *day != d("2026-12-08")).collect();
    assert_eq!(morning.schedule_changes(&dropped), ["OKC", "SAS"]);
}

/// The coefficients with an opponent that counts for half of what four games say of it, and home a little.
fn against() -> Coefficients {
    Coefficients { opponent: Some(Opponent { games: 4.0, home: 0.02, lopsided: 0.0 }), ..coefficients() }
}

#[test]
fn a_night_is_priced_for_who_it_is_against() {
    let (plain, sized) = (state(1, HashMap::new()), state_on(2, HashMap::new(), &against()));
    // the rows, and so the rest of a season, are the same: only a night knows whom it is against
    assert_eq!(sized.rows, plain.rows);
    let of = |s: &State| lines(s, &request(vec![1, 3], None)).unwrap().players;
    let (usual, told) = (of(&plain), of(&sized));
    for (before, after) in usual.iter().zip(&told) {
        for (was, is) in before.nights.iter().zip(&after.nights) {
            assert_eq!((was.chance, was.minutes), (is.chance, is.minutes));
            assert_eq!(is.line.unwrap().to_line(), sized.priced_on(after.player_id, is.date).unwrap().line);
        }
    }
    // SAS makes 35 points a game and OKC 41: Wemby plays the team that gives up less
    let points = |p: &PlayerLines, n: usize| p.nights[n].line.unwrap().to_line()[0];
    assert!(points(&told[0], 0) < points(&usual[0], 0) && points(&told[1], 0) > points(&usual[1], 0));
    // the blocks are even, so there it is home (Dec 6) or away (Dec 8) alone
    let blocks =
        |n: usize| told[0].nights[n].line.unwrap().to_line()[4] / usual[0].nights[n].line.unwrap().to_line()[4];
    assert!((blocks(0) - 1.01).abs() < 1e-9 && (blocks(1) - 0.99).abs() < 1e-9);
    // and what the week comes to, in a line or under weights, is the sized nights
    let window = |p: &PlayerLines| p.window.as_ref().unwrap().line.unwrap().to_line()[0];
    let summed: f64 = told[0].nights.iter().map(|n| n.expected_line.unwrap().to_line()[0]).sum();
    assert!((window(&told[0]) - summed).abs() < 1e-9 && window(&told[0]) != window(&usual[0]));
}

#[test]
fn a_final_moves_the_nights_against_the_teams_that_played() {
    let before = state_on(1, HashMap::new(), &against());
    // the same rows, on a last game OKC gave up more rebounds in
    let mut inputs = inputs(HashMap::new());
    inputs.lines.iter_mut().filter(|l| l.player_id == 2).last().unwrap().stats[1] += 12.0;
    let mut after = state_from(2, &inputs, &against());
    (after.rows, after.projections) = (before.rows.clone(), before.projections.clone());
    let moved = changes(&before, &after).players;
    let moved: Vec<i64> = moved.iter().map(|c| c.player_id).collect();
    assert!(moved.contains(&1) && moved.contains(&2), "their rebounds against OKC: {moved:?}");
    assert_ne!(before.against, after.against);
}

#[test]
fn a_teammate_out_owes_his_minutes_and_the_shares_add_up() {
    // the example player is out for the next game: his teammate's minutes that night carry his share
    let s = state(1, HashMap::from([(1, Availability { out_next: true, ..Default::default() })]));
    let mut asked = request(vec![2, 4], None);
    asked.owed = true;
    let answer = lines(&s, &asked).unwrap();
    let first = &answer.players[0].nights[0];
    let owed = first.owed.as_ref().expect("owed asked for");
    let from_out = owed.iter().find(|o| o.player_id == 1).expect("the out regular is owed");
    // four games played against a prior worth more: the role part moves little on this morning
    assert!(from_out.minutes > 0.1, "an out regular leaves minutes: {owed:?}");
    assert!(owed.iter().all(|o| o.player_id != 2), "never owed to himself");
    let shared: f64 = owed.iter().map(|o| o.minutes).sum();
    let available = first.available_minutes.expect("available asked for");
    assert!((shared + available - first.minutes).abs() < 1e-9);
    assert!(available < first.minutes);

    // the other team's player is owed nothing from him
    let other = &answer.players[1].nights[0];
    assert!(other.owed.as_ref().unwrap().iter().all(|o| o.player_id != 1));

    // without the flag, neither field is sent
    let plain = lines(&s, &request(vec![2], None)).unwrap();
    let night = serde_json::to_value(&plain.players[0].nights[0]).unwrap();
    assert!(night.get("owed").is_none() && night.get("available_minutes").is_none());
}

#[test]
fn a_note_that_holds_while_a_teammate_is_out_is_owed_to_that_teammate() {
    // the example player is out next game, and his teammate's note gives him 36 minutes until he is back
    let coeffs = coefficients();
    let mut inputs = inputs(HashMap::from([(1, Availability { out_next: true, ..Default::default() })]));
    inputs.notes = HashMap::from([(
        2,
        Note {
            id: 9,
            player_id: 2,
            kind: "role".to_string(),
            written: NaiveDateTime::new(d("2026-12-05"), chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
            review_date: d("2026-12-31"),
            minutes: Some(36.0),
            usage: None,
            games: None,
            return_date: None,
            until_date: None,
            depends_on: Some(1),
        },
    )]);
    let built = build(&inputs, &coeffs);
    let at = NaiveDateTime::new(d("2026-12-06"), chrono::NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    let s = State::new(1, at, &inputs, built, &coeffs, &schedule());
    let mut asked = request(vec![2], None);
    asked.owed = true;
    let answer = lines(&s, &asked).unwrap();
    let first = &answer.players[0].nights[0];
    let owed = first.owed.as_ref().expect("owed asked for");
    let available = first.available_minutes.expect("available asked for");
    // with every regular available the note would not hold: his own role's minutes, well under 36
    assert!(available < 30.0, "the note left out of his minutes with everyone back: {available}");
    assert_eq!(owed.first().map(|o| o.player_id), Some(1), "the note's minutes are the example player's: {owed:?}");
    let shared: f64 = owed.iter().map(|o| o.minutes).sum();
    assert!((shared + available - first.minutes).abs() < 1e-9);
    assert!((first.minutes - 36.0).abs() < 1e-9, "the note holds while he is out: {}", first.minutes);
}

#[test]
fn a_state_says_whether_it_is_a_morning_or_a_rerun() {
    let s = state(1, HashMap::new());
    assert_eq!(s.basis, engine::contract::Basis::Morning);
    let answer = serde_json::to_value(lines(&s, &request(vec![1], None)).unwrap()).unwrap();
    assert_eq!(answer["state"]["basis"], json!("morning"));
    let later = State { version: 2, basis: engine::contract::Basis::Rerun, ..s.clone() };
    let answer = serde_json::to_value(lines(&later, &request(vec![1], None)).unwrap()).unwrap();
    assert_eq!(answer["state"]["basis"], json!("rerun"));
    assert_eq!(later.rows_moved(&s), 0);
}
