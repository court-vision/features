//! The league math on a baseball league: a starter who pitches on one of his team's five days, two games in
//! a day, a value for each kind of slot, and a pitcher expected to cost his team points.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use fantasy::day::{self, DayRequest, IrAsk, Move, Plan, ReactionAsk, Statuses};
use fantasy::matchup::{self, MatchupRequest};
use fantasy::price::{price, ByKind, Night, NightLine, Priced, Pricer, Projected, Scoring, Source};
use fantasy::request::LeagueRequest;
use fantasy::seat::{active_slots, seat_day};
use fantasy::stream::{self, SeasonRequest, StreamRequest};
use fantasy::values::{price_league, WindowIn};
use serde_json::{json, Value};
use sport::StatLine;

const HITTER: usize = 0;
const PITCHER: usize = 1;

const C: i64 = 0;
const UTIL: i64 = 12;
const P: i64 = 13;
const SP: i64 = 14;
const RP: i64 = 15;
const BE: i64 = 16;
const IR: i64 = 17;

/// Monday, and the week it opens.
const MONDAY: &str = "2027-05-03";

fn on(day: u64) -> NaiveDate {
    MONDAY.parse::<NaiveDate>().unwrap() + chrono::Days::new(day)
}

/// A game: what he is worth if he plays it, and the chance he does.
fn game(value: f64, chance: f64) -> Night {
    Night { value, chance }
}

fn bat(value: f64) -> ByKind {
    ByKind::default().and(HITTER, game(value, 0.9))
}

fn arm(value: f64) -> ByKind {
    ByKind::default().and(PITCHER, game(value, 1.0))
}

/// The engine's side: every player's days by day of the week; a day he isn't in is not his.
#[derive(Default)]
struct Engine {
    nights: BTreeMap<String, Vec<NaiveDate>>,
    players: HashMap<i64, (String, BTreeMap<NaiveDate, ByKind>)>,
}

/// San Diego plays all seven days, whoever pitches.
fn engine(players: Vec<(i64, Vec<(u64, ByKind)>)>) -> Engine {
    Engine {
        nights: [("SD".to_string(), (0..7).map(on).collect())].into(),
        players: players
            .into_iter()
            .map(|(id, days)| (id, ("SD".to_string(), days.into_iter().map(|(d, n)| (on(d), n)).collect())))
            .collect(),
    }
}

impl Source for Engine {
    fn known_from(&self) -> NaiveDate {
        on(0)
    }

    fn team_nights(&self, team: &str) -> &[NaiveDate] {
        self.nights.get(team).map_or(&[][..], Vec::as_slice)
    }

    fn teams(&self) -> Vec<&str> {
        self.nights.keys().map(String::as_str).collect()
    }

    fn stats(&self) -> Vec<&'static str> {
        vec!["r", "k", "ip"]
    }

    fn pricer(&self, _scoring: &Scoring) -> Box<dyn Pricer + '_> {
        Box::new(Recorded(self))
    }

    fn pools(&self) -> Vec<Vec<StatLine>> {
        let lines = |key: &'static str| (0..4).map(|n| StatLine::from([(key, f64::from(n))])).collect();
        vec![lines("r"), lines("k")]
    }

    /// A run a game at bat, a strikeout for each of his points on the mound.
    fn line_on(&self, player_id: i64, day: NaiveDate, kind: usize) -> Option<NightLine> {
        let night = self.players.get(&player_id)?.1.get(&day)?.in_kind(kind)?;
        let line = if kind == HITTER { StatLine::from([("r", 1.0)]) } else { StatLine::from([("k", night.value)]) };
        Some(NightLine { line, chance: night.chance })
    }
}

struct Recorded<'a>(&'a Engine);

impl Pricer for Recorded<'_> {
    fn player(&self, player_id: i64) -> Option<Projected<'_>> {
        let (team, days) = self.0.players.get(&player_id)?;
        Some(Projected {
            team: Some(team.clone()),
            on: Box::new(move |day| days.get(&day).copied().unwrap_or_default()),
            per_game: 0.0,
        })
    }
}

/// A league of one priced week: your roster is `mine`, each a player's id, his slots and the one he is in.
fn league(engine: &Engine, slots: Value, mine: &[(i64, &[&str], &str)]) -> (LeagueRequest, Priced) {
    let player = |(id, slots, slot): &(i64, &[&str], &str)| {
        json!({"name": format!("Player {id}"), "espn_id": id, "player_id": id, "team": "SD", "slots": slots,
               "slot": slot, "fallback": {"value": 2.0, "chance": 1.0}})
    };
    let req: LeagueRequest = serde_json::from_value(json!({
        "sport": "mlb", "today": MONDAY, "weights": {}, "roster_slots": slots, "mine": 1,
        "weeks": [{"number": 1, "start": MONDAY, "days": 7}], "periods": {"1": [1]},
        "current_matchup": 1, "regular_season_matchups": 1, "playoff_teams": 1,
        "standings": [], "schedule": [], "free_agents": [],
        "rosters": [{"league_team_id": 1, "team_name": "Sluggers", "players": mine.iter().map(player).collect::<Vec<_>>()}],
    }))
    .unwrap();
    let priced = price(&req, engine).unwrap();
    (req, priced)
}

/// What each of your players adds to the lineup of a day.
fn seated(req: &LeagueRequest, priced: &Priced, day: u64) -> Vec<f64> {
    let players: Vec<_> = priced.rosters[0].players.iter().collect();
    let (points, total) = seat_day(&players, on(day), &active_slots(&req.roster_slots), None);
    assert!((points.iter().sum::<f64>() - total).abs() < 1e-9);
    points
}

#[test]
fn a_starter_has_a_game_only_on_the_day_he_starts() {
    let engine = engine(vec![(1, vec![(1, arm(15.0)), (6, arm(13.0))]), (2, (0..7).map(|d| (d, bat(3.0))).collect())]);
    let (req, priced) = league(
        &engine,
        json!({"P": 1, "UTIL": 1, "BE": 1}),
        &[(1, &["SP", "P"], "P"), (2, &["C", "UTIL"], "UTIL"), (3, &["SP", "P"], "BE")],
    );
    let players = &priced.rosters[0].players;
    assert_eq!(players[0].nights.keys().copied().collect::<Vec<_>>(), [on(1), on(6)]);
    assert_eq!(players[0].per_game, 14.0);
    let window = price_league(&req, &priced, &WindowIn::default()).unwrap();
    let games = |n: usize| (window.rostered[0][n].team_games, window.rostered[0][n].games, window.rostered[0][n].value);
    assert_eq!(games(0), (2, 2.0, 28.0));
    assert_eq!(games(1), (7, 6.3, 18.9));
    assert_eq!(seated(&req, &priced, 0), [0.0, 2.7, 2.0], "the third has no projection: his average, every day");
    assert_eq!(seated(&req, &priced, 1), [15.0, 2.7, 0.0]);
}

#[test]
fn two_games_in_a_day_count_twice() {
    let both = Night::of_games(&[game(3.0, 0.9), game(2.0, 0.6)]).unwrap();
    let engine = engine(vec![(1, vec![(0, ByKind::only(both)), (1, bat(3.0))])]);
    let (req, priced) = league(&engine, json!({"UTIL": 1}), &[(1, &["UTIL"], "UTIL")]);
    let day = seated(&req, &priced, 0)[0];
    assert!((day - (2.7 + 1.2)).abs() < 1e-9);
    let window = price_league(&req, &priced, &WindowIn::default()).unwrap();
    assert_eq!((window.rostered[0][0].games, window.rostered[0][0].value), (2.4, 6.6));
}

#[test]
fn nobody_is_seated_who_would_cost_points() {
    let engine = engine(vec![(1, vec![(0, arm(-1.5)), (5, arm(9.0))])]);
    let (req, priced) = league(&engine, json!({"P": 1, "BE": 1}), &[(1, &["SP", "P"], "P")]);
    assert_eq!(seated(&req, &priced, 0), [0.0]);
    assert_eq!(seated(&req, &priced, 5), [9.0]);
    let window = price_league(&req, &priced, &WindowIn::default()).unwrap();
    assert_eq!((window.rostered[0][0].value, window.rostered[0][0].started), (9.0, Some(9.0)));
    // once he is pitching in your lineup, he costs you what he costs you
    let players: Vec<_> = priced.rosters[0].players.iter().collect();
    let half = BTreeMap::from([("SD".to_string(), 0.5)]);
    assert_eq!(seat_day(&players, on(0), &["P".to_string()], Some(&half)).1, -0.75);
}

#[test]
fn a_locked_spot_is_taken_even_by_one_who_does_not_play() {
    let mut engine = engine(vec![(1, vec![(3, arm(16.0))]), (2, vec![(0, arm(11.0))])]);
    engine.nights.insert("LAD".to_string(), vec![on(0)]);
    engine.players.get_mut(&2).unwrap().0 = "LAD".to_string();
    let starter: &[&str] = &["SP", "P"];
    let (_, priced) = league(&engine, json!({"P": 1, "BE": 1}), &[(1, starter, "P"), (2, starter, "BE")]);
    let players: Vec<_> = priced.rosters[0].players.iter().collect();
    let on_monday = |left: &BTreeMap<String, f64>| seat_day(&players, on(0), &["P".to_string()], Some(left)).1;
    assert_eq!(on_monday(&BTreeMap::new()), 11.0);
    assert_eq!(on_monday(&BTreeMap::from([("SD".to_string(), 0.5)])), 0.0, "San Diego has begun: he holds the one P");
}

#[test]
fn a_player_counts_in_a_slot_as_whom_it_is_for() {
    // The first hits every day and starts on Tuesday; the second is a catcher who once pitched.
    let two_way = |d: u64| if d == 1 { bat(4.0).and(PITCHER, game(15.0, 1.0)) } else { bat(4.0) };
    let engine = engine(vec![
        (1, (0..7).map(|d| (d, two_way(d))).collect()),
        (2, (0..7).map(|d| (d, bat(3.0))).collect()),
        (3, vec![(1, arm(14.0))]),
    ]);
    let both: &[&str] = &["UTIL", "SP", "P"];
    let caught: &[&str] = &["C", "UTIL", "P"];
    let (req, priced) = league(&engine, json!({"UTIL": 1, "P": 1}), &[(1, both, "UTIL"), (2, caught, "BE")]);
    assert_eq!(seated(&req, &priced, 0), [3.6, 0.0], "the catcher has no spot: P is a pitcher's");
    assert_eq!(seated(&req, &priced, 1), [15.0, 2.7]);
    // with another starter for the one P, he adds more at bat
    let (req, priced) = league(&engine, json!({"UTIL": 1, "P": 1}), &[(1, both, "UTIL"), (3, &["SP", "P"], "P")]);
    let day = seated(&req, &priced, 1);
    assert!((day[0] - 3.6).abs() < 1e-9 && day[1] == 14.0, "{day:?}");
}

#[test]
fn two_who_hit_and_pitch_are_seated_together_not_one_by_one() {
    // in either order, the first pitches and the second hits: turning either alone is worth less
    let start =
        |hits: f64, pitches: f64| ByKind::default().and(HITTER, game(hits, 1.0)).and(PITCHER, game(pitches, 1.0));
    let engine = engine(vec![(1, vec![(0, start(8.0, 10.0))]), (2, vec![(0, start(11.0, 12.0))])]);
    let both: &[&str] = &["UTIL", "P"];
    let slots = json!({"UTIL": 1, "P": 1});
    let (req, priced) = league(&engine, slots.clone(), &[(1, both, "BE"), (2, both, "BE")]);
    assert_eq!(seated(&req, &priced, 0), [10.0, 11.0]);
    let (req, priced) = league(&engine, slots, &[(2, both, "BE"), (1, both, "BE")]);
    assert_eq!(seated(&req, &priced, 0), [11.0, 10.0]);
    // a league with no pitcher's slot still has his bat
    let (req, priced) = league(&engine, json!({"UTIL": 1}), &[(1, both, "BE")]);
    assert_eq!(seated(&req, &priced, 0), [8.0]);
}

// ------------------------------------------------------------------ the day's lineup

/// One board player: his id, slot, eligible slots, and whether his team plays.
fn board(players: &[(i64, i64, &[i64], bool)], counts: Value) -> DayRequest {
    let players: Vec<Value> = players
        .iter()
        .map(|(id, slot, eligible, has_game)| {
            let slots: Vec<i64> = eligible.iter().copied().chain([BE, IR]).collect();
            json!({"player_id": id, "nba_id": id, "name": format!("Player {id}"), "slot_id": slot,
                   "eligible_slot_ids": slots, "has_game": has_game, "value": 2.0})
        })
        .collect();
    let active: Vec<i64> = (0..16).chain([19]).collect();
    serde_json::from_value(json!({
        "day": MONDAY, "sport": "mlb", "weights": {}, "slot_counts": counts, "players": players,
        "rules": {"active": active, "bench": BE, "ir": IR, "out": ["OUT"], "ir_statuses": ["OUT"], "doubtful": []},
        "fill": {"statuses": "espn"},
    }))
    .unwrap()
}

fn fill(engine: &Engine, req: &DayRequest) -> Plan {
    day::answer(req, Some(engine)).unwrap().fill.unwrap()
}

fn made(plan: &Plan) -> Vec<(&str, i64, i64, i64)> {
    plan.moves.iter().map(|m: &Move| (m.role.as_str(), m.player_id, m.from_slot_id, m.to_slot_id)).collect()
}

#[test]
fn the_days_starter_takes_the_spot_of_one_who_is_not_pitching() {
    let engine = engine(vec![(1, vec![(3, arm(16.0))]), (2, vec![(0, arm(11.0))])]);
    let starter: &[i64] = &[P, SP];
    let mut req = board(&[(1, P, starter, true), (2, BE, starter, true)], json!({"13": 1, "16": 3}));
    let plan = fill(&engine, &req);
    assert_eq!(made(&plan), [("start", 2, BE, P), ("bench", 1, P, BE)]);
    assert_eq!(plan.moves[1].note.as_deref(), Some("not playing today"));
    // nobody else pitches: he keeps his spot, which costs nothing
    req.players[1].has_game = false;
    assert!(fill(&engine, &req).moves.is_empty());
}

#[test]
fn a_starter_expected_to_cost_points_sits_and_leaves_his_spot_open() {
    let engine = engine(vec![(1, vec![(0, arm(-2.0))]), (2, vec![(0, arm(-1.0))]), (3, vec![(0, arm(6.0))])]);
    let starter: &[i64] = &[P, SP];
    let mut players = vec![(1, P, starter, true), (2, BE, starter, true)];
    let counts = json!({"13": 1, "16": 3});
    let req = board(&players, counts.clone());
    let plan = fill(&engine, &req);
    assert_eq!(made(&plan), [("bench", 1, P, BE)], "and the other one, who would too, doesn't take it");
    assert_eq!(plan.moves[0].note.as_deref(), Some("expected to cost points"));
    assert_eq!(plan.summary, "1 move(s): bench Player 1 (expected to cost points)");
    players.push((3, BE, starter, true));
    assert_eq!(made(&fill(&engine, &board(&players, counts.clone()))), [("bench", 1, P, BE), ("start", 3, BE, P)]);
    // his game has started: he stays
    let mut late = req.clone();
    late.players[0].locked = true;
    assert!(fill(&engine, &late).moves.is_empty());
    // a stored average below zero says nothing of today
    let mut unknown = req;
    unknown.players[0].nba_id = None;
    unknown.players[0].value = -2.0;
    assert!(fill(&engine, &unknown).moves.is_empty());
}

#[test]
fn one_who_hits_and_pitches_moves_to_where_he_is_worth_more() {
    let both: &[i64] = &[UTIL, P, SP];
    let hitter: &[i64] = &[C, UTIL, P];
    let start = bat(4.0).and(PITCHER, game(15.0, 1.0));
    let engine = engine(vec![(1, vec![(0, start)]), (2, vec![(0, bat(3.0))]), (3, vec![(0, arm(9.0))])]);
    let counts = json!({"12": 1, "13": 1, "16": 3});
    // the catcher who once pitched takes the bat's spot, never P
    let req = board(&[(1, UTIL, both, true), (2, BE, hitter, true)], counts.clone());
    assert_eq!(made(&fill(&engine, &req)), [("shift", 1, UTIL, P), ("start", 2, BE, UTIL)]);
    // P is held by one who pitches today: he stays at bat
    let req = board(&[(1, UTIL, both, true), (3, P, &[P, SP], true)], counts.clone());
    assert!(fill(&engine, &req).moves.is_empty());
    // and from the bench he takes the bat's spot for want of the other
    let req = board(&[(1, BE, both, true), (3, P, &[P, SP], true)], counts);
    assert_eq!(made(&fill(&engine, &req)), [("start", 1, BE, UTIL)]);
}

#[test]
fn a_reaction_and_a_return_from_ir_find_the_same_spots() {
    let both: &[i64] = &[UTIL, P, SP];
    let start = bat(4.0).and(PITCHER, game(15.0, 1.0));
    let engine = engine(vec![(1, vec![(0, start)]), (2, vec![(0, bat(3.0))]), (3, vec![(0, arm(9.0))])]);
    let counts = json!({"12": 1, "13": 1, "16": 3, "17": 1});
    // the bat on the bench gets the spot of the one who goes to pitch
    let mut req = board(&[(1, UTIL, both, true), (2, BE, &[C, UTIL], true)], counts.clone());
    req.reaction = Some(ReactionAsk { trigger_player_id: 2, statuses: Statuses::Espn });
    let reaction = day::answer(&req, Some(&engine)).unwrap().reaction.unwrap();
    assert_eq!(made(&reaction), [("shift", 1, UTIL, P), ("start", 2, BE, UTIL)]);
    // off IR he pitches where there is room for it, and hits where there isn't
    let back = |players: &[(i64, i64, &[i64], bool)]| {
        let mut req = board(players, counts.clone());
        req.ir = Some(IrAsk { playing: Statuses::Espn });
        let ir = day::answer(&req, Some(&engine)).unwrap().ir.unwrap();
        ir[0].mv.as_ref().map(|m| (m.player_id, m.to_slot_id))
    };
    assert_eq!(back(&[(1, IR, both, true)]), Some((1, P)));
    assert_eq!(back(&[(1, IR, both, true), (3, P, &[P, SP], true)]), Some((1, UTIL)));
}

#[test]
fn one_who_hits_today_holds_no_pitchers_spot() {
    let both: &[i64] = &[UTIL, P, SP];
    let starter: &[i64] = &[P, SP];
    let engine = engine(vec![(1, vec![(0, bat(4.0))]), (2, vec![(0, bat(3.0))]), (3, vec![(0, arm(9.0))])]);
    let counts = json!({"12": 1, "13": 1, "16": 3});
    // the bat's spot is open: he goes there, and today's starter takes his
    let req = board(&[(1, P, both, true), (3, BE, starter, true)], counts.clone());
    assert_eq!(made(&fill(&engine, &req)), [("shift", 1, P, UTIL), ("start", 3, BE, P)]);
    // it is taken: today's starter comes in for him all the same
    let mut req = board(&[(1, P, both, true), (2, UTIL, &[C, UTIL], true), (3, BE, starter, true)], counts);
    let plan = fill(&engine, &req);
    assert_eq!(made(&plan), [("start", 3, BE, P), ("bench", 1, P, BE)]);
    assert_eq!(plan.moves[1].note.as_deref(), Some("nothing to do in that slot today"));
    // his game has started: he stays where he is
    req.players[0].locked = true;
    assert!(fill(&engine, &req).moves.is_empty());
}

#[test]
fn an_unpriced_player_is_whom_his_first_slot_says() {
    let nobody = engine(vec![]);
    let counts = json!({"0": 1, "13": 1, "15": 1, "16": 3});
    let caught: &[i64] = &[C, UTIL, P];
    let req = board(&[(1, BE, caught, true), (2, BE, &[P, RP], true), (3, BE, caught, true)], counts);
    let plan = fill(&nobody, &req);
    let mut spots: Vec<(i64, i64)> = plan.moves.iter().map(|m| (m.player_id, m.to_slot_id)).collect();
    spots.sort();
    assert_eq!(spots, [(1, C), (2, P)], "the second catcher sits beside an open P and RP");
}

// ------------------------------------------------------------------ the list and the matchup

#[test]
fn a_streamer_is_worth_his_starts() {
    let engine = engine(vec![
        (1, vec![(1, arm(15.0)), (6, arm(-3.0))]),
        (2, (0..7).map(|d| (d, bat(3.0))).collect()),
        (3, vec![(1, arm(-3.0))]),
    ]);
    let week: Vec<u64> = (0..7).collect();
    let list = |on_day: u64| {
        let req: StreamRequest = serde_json::from_value(json!({
            "mode": "week", "start": MONDAY, "today": MONDAY, "on_day": on(on_day), "sport": "mlb", "weights": {},
            "players": [{"espn_id": 1, "nba_id": 1, "game_days": week}, {"espn_id": 2, "nba_id": 2, "game_days": week}],
        }))
        .unwrap();
        stream::answer(&req, Some(&engine)).unwrap().players
    };
    let players = list(1);
    assert_eq!(players.iter().map(|p| (p.espn_id, p.score)).collect::<Vec<_>>(), [(2, 18.9), (1, 15.0)]);
    assert_eq!(players[1].live_values, Some(vec![0.0, 15.0, 0.0, 0.0, 0.0, 0.0, 0.0]), "he would sit on Sunday");
    let req: SeasonRequest = serde_json::from_value(json!({
        "today": MONDAY, "sport": "mlb", "weights": {}, "players": [1, 2, 3], "days": [on(0), on(1), on(6)],
    }))
    .unwrap();
    let season = stream::season_prices(&req, Some(&engine)).unwrap().players;
    assert_eq!(season.iter().map(|p| p.per_game).collect::<Vec<_>>(), [Some(2.14), Some(2.7), Some(0.0)]);
    assert_eq!(season[0].nights, Some(vec![None, Some(15.0), Some(-3.0)]), "a day says what it is");
}

#[test]
fn a_matchups_categories_count_a_player_as_what_he_does() {
    let start = bat(4.0).and(PITCHER, game(8.0, 1.0));
    let engine = engine(vec![(1, vec![(0, bat(4.0)), (1, start), (2, arm(-1.0))])]);
    let req: MatchupRequest = serde_json::from_value(json!({
        "start": MONDAY, "today": MONDAY, "last_day": 6, "sport": "mlb", "weights": {},
        "categories": [{"key": "r", "higher_is_better": true}, {"key": "k", "higher_is_better": true}],
        "base": [{"totals": {"r": 10.0, "k": 20.0}}, {"totals": {"r": 10.0, "k": 20.0}}],
        "current": [0.0, 0.0], "opponent": [],
        "you": [{"player_id": 1, "name": "Player 1", "value": 0.0, "game_days": [0, 1, 2, 3], "counts": true}],
    }))
    .unwrap();
    let got = matchup::answer(&req, Some(&engine)).unwrap().categories.unwrap();
    // Monday at bat, Tuesday on the mound, Wednesday's start he sits, and no game of his on Thursday
    let totals: Vec<(&str, f64)> = got.rows.iter().map(|row| (row.key.as_str(), row.you_before)).collect();
    assert_eq!(totals, [("r", 10.9), ("k", 28.0)]);
}

#[test]
fn a_bad_start_under_way_costs_what_is_left_of_it() {
    let engine = engine(vec![(1, vec![(0, arm(-2.0))])]);
    let ask = |left: Option<f64>, categories: Value| {
        let req: MatchupRequest = serde_json::from_value(json!({
            "start": MONDAY, "today": MONDAY, "last_day": 6, "sport": "mlb", "weights": {}, "categories": categories,
            "base": [{"totals": {"k": 20.0}}, {"totals": {"k": 20.0}}], "current": [50.0, 50.0], "opponent": [],
            "you": [{"player_id": 1, "name": "Player 1", "value": 0.0, "game_days": [0], "counts": true,
                     "tonight_left": left}],
        }))
        .unwrap();
        matchup::answer(&req, Some(&engine)).unwrap()
    };
    let points = |left: Option<f64>| ask(left, Value::Null).you.before;
    assert_eq!(points(None), 50.0, "he can still sit");
    assert_eq!(points(Some(0.5)), 49.0);
    let strikeouts = |left: Option<f64>| {
        ask(left, json!([{"key": "k", "higher_is_better": true}])).categories.unwrap().rows[0].you_before
    };
    assert_eq!((strikeouts(None), strikeouts(Some(0.5))), (20.0, 19.0));
}
