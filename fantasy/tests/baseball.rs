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

/// Who has an id from here up relieves.
const RELIEVERS: i64 = 100;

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

    /// A run a game at bat, a strikeout for each of his points on the mound: six innings of a starter, one of
    /// a reliever.
    fn line_on(&self, player_id: i64, day: NaiveDate, kind: usize) -> Option<NightLine> {
        let night = self.players.get(&player_id)?.1.get(&day)?.in_kind(kind)?;
        let (starts, outs) = if player_id >= RELIEVERS { (0.0, 3.0) } else { (1.0, 18.0) };
        let line = match kind {
            HITTER => StatLine::from([("r", 1.0)]),
            _ => StatLine::from([("k", night.value), ("gs", starts), ("outs", outs)]),
        };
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

/// A week's matchup: your players and the opponent's, each by his id, with the days his team plays from today.
fn week(today: u64, you: &[i64], opponent: &[i64], more: Value) -> MatchupRequest {
    let side = |ids: &[i64]| -> Vec<Value> {
        let days: Vec<u64> = (today..7).collect();
        let player =
            |id: &i64| json!({"player_id": id, "name": format!("Player {id}"), "value": 0.0, "game_days": days});
        ids.iter().map(player).collect()
    };
    let mut req = json!({
        "start": MONDAY, "today": on(today), "last_day": 6, "sport": "mlb", "weights": {}, "current": [100.0, 100.0],
        "you": side(you), "opponent": side(opponent),
    });
    req.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(req).unwrap()
}

fn starts(most: f64, before: f64, today: f64) -> Value {
    json!({"stat": "gs", "most": most, "before": before, "today": today})
}

#[test]
fn a_matchup_counts_the_starts_a_limit_leaves() {
    // on Thursday, with one start left: 9 points today, 15 and 14 on Saturday, a reliever's 2 every day
    let relief = (3..7).map(|d| (d, arm(2.0))).collect();
    let engine = engine(vec![
        (1, vec![(3, arm(9.0))]),
        (2, vec![(5, arm(15.0))]),
        (3, vec![(5, arm(14.0))]),
        (4, vec![(6, arm(20.0))]),
        (100, relief),
    ]);
    let ask = |you: &[i64], more: Value| matchup::answer(&week(3, you, &[1, 2, 3, 100], more), Some(&engine)).unwrap();
    let free = ask(&[1, 2, 3, 100], json!({}));
    assert_eq!((free.you.before, free.opponent, free.limit), (146.0, 146.0, None));

    let got = ask(&[1, 2, 3, 100], json!({"limit": [starts(12.0, 11.0, 0.0), starts(12.0, 4.0, 0.0)]}));
    // Saturday reaches the limit and counts whole; today's start would have closed it
    assert_eq!((got.you.before, got.opponent), (100.0 + 15.0 + 14.0 + 8.0, 146.0));
    let used = got.limit.unwrap();
    assert_eq!((used.key.as_str(), used.you_before, used.opponent), ("gs", 13.0, 7.0));
    assert!(got.win_chance.before.unwrap() < 0.5);

    // reached before today: only relief is left, and a starter picked up for Sunday adds nothing
    let add = json!({"player_id": 4, "name": "Player 4", "value": 0.0, "game_days": [3, 4, 5, 6]});
    let moves = json!({"limit": [starts(12.0, 12.0, 0.0), starts(12.0, 4.0, 0.0)], "adds": [add],
                       "moves": [{"day": 4, "add": 4, "drop": 3}]});
    let got = ask(&[1, 2, 3, 100], moves);
    assert_eq!((got.you.before, got.you.after), (108.0, 108.0));
    assert_eq!((got.moves[0].add_points, got.moves[0].drop_points), (0.0, 0.0));

    // a start to spare: he adds his 20 for the 14 who leaves
    let moves = json!({"limit": [starts(12.0, 9.0, 0.0), starts(12.0, 4.0, 0.0)], "adds": [
        {"player_id": 4, "name": "Player 4", "value": 0.0, "game_days": [3, 4, 5, 6]}],
        "moves": [{"day": 4, "add": 4, "drop": 3}]});
    let got = ask(&[1, 2, 3, 100], moves);
    assert_eq!((got.you.before, got.you.after), (146.0, 152.0));
    assert_eq!((got.moves[0].add_points, got.moves[0].drop_points), (20.0, 14.0));
}

#[test]
fn a_start_under_way_is_among_those_used() {
    let engine = engine(vec![(1, vec![(3, arm(10.0))]), (2, vec![(4, arm(12.0))])]);
    let half_way = |before: f64| {
        let mut req = week(3, &[1, 2], &[], json!({"limit": [starts(12.0, before, 1.0), starts(12.0, 0.0, 0.0)]}));
        req.you[0].tonight_left = Some(0.5);
        matchup::answer(&req, Some(&engine)).unwrap()
    };
    // it is the twelfth, so tomorrow's doesn't count
    let got = half_way(11.0);
    assert_eq!((got.you.before, got.limit.unwrap().you_before), (105.0, 12.0));
    assert_eq!(half_way(10.0).you.before, 117.0);
    // the limit was reached yesterday, so the rest of it doesn't either
    assert_eq!(half_way(12.0).you.before, 100.0);
}

#[test]
fn a_start_that_would_cost_points_uses_none_up() {
    // one start left, and today's would cost 3 points: he sits, and tomorrow's is made
    let engine = engine(vec![(1, vec![(3, arm(-3.0))]), (2, vec![(4, arm(12.0))])]);
    let limit = json!({"limit": [starts(12.0, 11.0, 0.0), starts(12.0, 0.0, 0.0)]});
    let got = matchup::answer(&week(3, &[1, 2], &[], limit), Some(&engine)).unwrap();
    assert_eq!((got.you.before, got.limit.unwrap().you_before), (112.0, 12.0));
}

#[test]
fn a_staff_short_of_its_innings_loses_what_the_league_says() {
    let engine = engine(vec![(1, vec![(3, arm(6.0))]), (100, vec![(4, arm(1.0))])]);
    let ask = |you: &[i64], so_far: f64| {
        let side = |r: f64, k: f64, outs: f64, er: f64| {
            let raw = json!({"er": er, "outs": outs});
            json!({"totals": {"r": r, "k": k, "era": 27.0 * er / outs}, "raw": raw})
        };
        let era =
            json!({"key": "era", "higher_is_better": false, "numerator": "er", "denominator": "outs", "per": 27.0});
        let more = json!({
            "categories": [{"key": "r", "higher_is_better": true}, {"key": "k", "higher_is_better": true}, era],
            "base": [side(20.0, 30.0, so_far, 1.0), side(30.0, 40.0, 150.0, 25.0)],
            "minimum": {"stat": "outs", "least": 30.0, "so_far": [so_far, 150.0], "loses": ["k", "era"]},
        });
        matchup::answer(&week(3, you, &[], more), Some(&engine)).unwrap()
    };
    let record = |got: &matchup::MatchupAnswer| {
        let r = got.categories.as_ref().unwrap().before;
        (r.wins, r.losses, r.ties)
    };
    // 6 innings so far. A start more makes 12 of the 10 they need, and the ERA is won
    let enough = ask(&[1], 18.0);
    assert_eq!((record(&enough), enough.minimum.as_ref().unwrap().you_before), ((1, 2, 0), 36.0));
    // an inning of relief doesn't, and it is lost
    let short = ask(&[100], 18.0);
    assert_eq!((record(&short), short.minimum.as_ref().unwrap().you_before), ((0, 3, 0), 21.0));
    assert!(short.win_chance.before.unwrap() < enough.win_chance.before.unwrap());

    let bad = json!({"minimum": {"stat": "outs", "least": 30.0, "so_far": [0.0, 0.0], "loses": ["whip"]}});
    assert!(matchup::check(&week(3, &[], &[], bad)).is_err(), "a category the league doesn't score");
}

#[test]
fn todays_start_is_kept_for_a_better_one() {
    // one start left. Player 1 pitches today, player 2 on Thursday, and player 100 relieves
    let engine = engine(vec![(1, vec![(0, arm(6.0))]), (2, vec![(3, arm(15.0))]), (100, vec![(0, arm(2.0))])]);
    let staff: &[i64] = &[P, SP];
    let ask = |before: f64, slot: i64| {
        let mut req = board(
            &[(1, slot, staff, true), (2, BE, staff, true), (100, BE, &[P, RP], true)],
            json!({"13": 1, "16": 5}),
        );
        req.limit = serde_json::from_value(json!({"limit": starts(12.0, before, 0.0), "last_day": on(6)})).unwrap();
        req
    };
    let plan = fill(&engine, &ask(11.0, P));
    assert_eq!(made(&plan), [("bench", 1, P, BE), ("start", 100, BE, P)]);
    assert_eq!(plan.moves[0].note.as_deref(), Some("a better start is ahead"));
    let plan = fill(&engine, &ask(12.0, P));
    assert_eq!(made(&plan), [("bench", 1, P, BE), ("start", 100, BE, P)]);
    assert_eq!(plan.moves[0].note.as_deref(), Some("no starts left"));
    // two left: both are made
    assert!(fill(&engine, &ask(10.0, P)).moves.is_empty());
    assert_eq!(made(&fill(&engine, &ask(10.0, BE))), [("start", 1, BE, P)]);

    // the matchup ends before Thursday's
    let mut req = ask(11.0, P);
    req.limit.as_mut().unwrap().last_day = on(2);
    assert!(fill(&engine, &req).moves.is_empty());
    // his game has begun: he has made his start, and stays
    let mut req = ask(11.0, P);
    req.players[0].locked = true;
    assert!(fill(&engine, &req).moves.is_empty());
    // a pinned one starts, whatever comes
    let mut req = ask(11.0, P);
    req.pinned = vec![1];
    assert!(fill(&engine, &req).moves.is_empty());
}

#[test]
fn a_pickups_starts_are_worth_what_they_add_to_yours() {
    // yours: 12 points on Tuesday and 8 on Friday. To be had: 15 on Wednesday, 9 on Friday, and a reliever
    let relief = (0..7).map(|d| (d, arm(1.0))).collect();
    let engine = engine(vec![
        (1, vec![(1, arm(12.0))]),
        (2, vec![(4, arm(8.0))]),
        (3, vec![(2, arm(15.0))]),
        (4, vec![(4, arm(9.0))]),
        (100, relief),
    ]);
    let list = |before: f64| {
        let days: Vec<i64> = (0..7).collect();
        let free: Vec<Value> =
            [3, 4, 100].iter().map(|id| json!({"espn_id": id, "nba_id": id, "game_days": days})).collect();
        let req: StreamRequest = serde_json::from_value(json!({
            "mode": "week", "start": MONDAY, "today": MONDAY, "on_day": MONDAY, "sport": "mlb", "weights": {},
            "players": free, "limit": {"limit": starts(12.0, before, 0.0), "last_day": on(6)},
            "staff": [{"nba_id": 1}, {"nba_id": 2}],
        }))
        .unwrap();
        let players = stream::answer(&req, Some(&engine)).unwrap().players;
        assert!(players.iter().all(|p| p.live_week.unwrap() >= 7.0), "what he scores is what it was");
        players.iter().map(|p| (p.espn_id, p.score)).collect::<Vec<_>>()
    };
    assert_eq!(list(0.0), [(3, 15.0), (4, 9.0), (100, 7.0)]);
    // two left, and yours use both: the third man's 15 takes the place of the 8, and Friday reaches the limit
    // with his 9 beside it
    assert_eq!(list(10.0), [(4, 9.0), (3, 7.0), (100, 7.0)]);
    // none left: only relief adds anything
    assert_eq!(list(12.0), [(100, 7.0), (3, 0.0), (4, 0.0)]);
}

#[test]
fn a_swap_weighs_a_start_the_limit_leaves_no_room_for() {
    let engine = engine(vec![(1, vec![(0, arm(20.0))]), (2, vec![(0, arm(14.0))]), (3, vec![(0, arm(12.0))])]);
    let ask = |before: f64, begun: bool| {
        let drop = json!({"espn_id": 9, "name": "Player 9", "value": 5.0, "source": "rolling", "games": 10});
        let req: StreamRequest = serde_json::from_value(json!({
            "mode": "daily", "start": MONDAY, "today": MONDAY, "on_day": MONDAY, "target_day": 0, "sport": "mlb",
            "weights": {}, "players": [{"espn_id": 3, "nba_id": 3, "game_days": [0], "free_agent": true}],
            "limit": {"limit": starts(12.0, before, 0.0), "last_day": on(6)},
            "staff": [{"nba_id": 1, "begun": begun}, {"nba_id": 2}],
            "swap": {"open_seat": false, "drops": [drop], "roster": [9], "limits": {}, "held": {}, "ratio": 1.0,
                     "evidence": false, "min_games": 5},
        }))
        .unwrap();
        stream::answer(&req, Some(&engine)).unwrap().swap.map(|s| s.pickup)
    };
    // today begins below the limit, so one more of today's counts whatever yours do
    assert_eq!(ask(11.0, false), Some(3));
    assert_eq!(ask(12.0, false), None);
}
