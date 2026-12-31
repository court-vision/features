//! The rules the model keeps, each on a season small enough to check on paper: four or eight games of one
//! team, and coefficients where a healthy player plays nine games in ten and one who is out comes back a
//! tenth at a time. `corpus.rs` says no price moved; these say what a price is meant to do.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use indexmap::IndexMap;

use engine::coefficients::{bundled, Coefficients, ListedReturns, Returning, SecondNights, Words};
use engine::model::{
    build_morning, minutes_for, outlooks, play_chances, play_lean, project, role_of, Availability, BenchShare, BoxLine,
    GameAhead, Line, Morning, PlayerState, Positions, Prior, Projection, AST, BUCKETS, HORIZON, MAX_MINUTES, PTS, REB,
    STL, TOV,
};
use engine::notes::RoleNote;
use engine::snapshot::{compress, Run};

const STAR: i64 = 1641705;
const STARTER: i64 = 2;
const BENCH: i64 = 3;
const LATE: i64 = 4;
const MOVED: i64 = 5;
const WAITING: i64 = 7;

/// What everyone here does per minute, in the line's order.
const PER_MINUTE: Line = [0.66, 0.2, 0.15, 0.03, 0.02, 0.06, 0.24, 0.5, 0.06, 0.16, 0.12, 0.15];

fn day(n: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 1).unwrap() + Duration::days(n)
}

/// `n` days, every other one from `from` on.
fn days(from: i64, n: i64) -> Vec<NaiveDate> {
    (0..n).map(|i| day(from + 2 * i)).collect()
}

/// Nothing fitted: each test turns on the part it is about.
fn coeffs() -> Coefficients {
    let mut c = bundled().unwrap();
    let healthy: Vec<f64> = (0..=HORIZON).map(|k| if k == 0 { 0.0 } else { 0.9 }).collect();
    let returning: Vec<f64> = (0..=HORIZON).map(|k| (0.1 * k as f64).min(0.8)).collect();
    c.plays = (0..BUCKETS).map(|b| if b == 0 { healthy.clone() } else { returning.clone() }).collect();
    c.played_once_back = vec![0.8; BUCKETS];
    (c.lean_prior_share, c.lean_attendance, c.mean_prior_share, c.mean_attendance) = (0.0, 0.0, 0.7, 0.85);
    (c.minutes_prior_games, c.near_prior_games, c.near_prior_half_life) = (0.0, None, 0.0);
    (c.minutes_half_life, c.near_memory, c.near_memory_half_life, c.near_memory_regular) = (0.0, None, 0.0, None);
    (c.situation_slope, c.near_slope, c.near_half_life, c.own_slope_ridge) = (0.0, None, 0.0, 0.0);
    (c.usage_slope, c.position_lift) = (0.0, 0.0);
    (c.near_level_minutes, c.near_rates_half_life, c.form_games, c.form_weight) = (0.0, 0.0, 0.0, 0.0);
    c.development.clear();
    c.near_development.clear();
    c.role_shares.clear();
    c.returning = Returning::default();
    c.words = Words::default();
    c.second_nights = SecondNights::default();
    c.volume_weights = [400.0; 12];
    c.shooting_weights = [300.0, 300.0, 150.0];
    c.opponent = None;
    c
}

/// The part a teammate's absence plays, turned on.
fn moved_by_absences() -> Coefficients {
    Coefficients { situation_slope: 0.3, usage_slope: 0.01, ..coeffs() }
}

fn per_game(minutes: f64) -> Line {
    PER_MINUTE.map(|v| v * minutes)
}

fn prior(minutes: f64) -> Prior {
    Prior { minutes, games: Some(70.0), per_game: per_game(minutes) }
}

fn line(player_id: i64, team: &str, game: i64, n: i64, minutes: f64) -> BoxLine {
    let game_id = format!("{team}{game}");
    BoxLine { player_id, team: team.into(), game_id, game_date: day(n), minutes, stats: per_game(minutes) }
}

fn priors() -> HashMap<i64, Prior> {
    [(STAR, 34.0), (STARTER, 30.0), (BENCH, 12.0), (LATE, 28.0), (MOVED, 26.0)]
        .into_iter()
        .map(|(pid, minutes)| (pid, prior(minutes)))
        .collect()
}

/// San Antonio's first four games, two days apart; the star sits out the ones not in `star`.
fn four_games(star: &[i64]) -> Vec<BoxLine> {
    let mut out = Vec::new();
    for (g, bench) in [12.0, 12.0, 22.0, 12.0].into_iter().enumerate() {
        let g = g as i64;
        if star.contains(&g) {
            out.push(line(STAR, "SAS", g, 2 * g, 34.0));
        }
        out.push(line(STARTER, "SAS", g, 2 * g, 30.0));
        out.push(line(BENCH, "SAS", g, 2 * g, bench));
    }
    out
}

fn built(
    lines: &[BoxLine],
    priors: &HashMap<i64, Prior>,
    ahead: &[(&str, Vec<NaiveDate>)],
    as_of: NaiveDate,
    teams: &[(i64, &str)],
    finished: &[&str],
) -> Morning {
    let ahead = ahead.iter().map(|(team, days)| (team.to_string(), days.clone())).collect();
    let teams: IndexMap<i64, String> = teams.iter().map(|(pid, team)| (*pid, team.to_string())).collect();
    let finished: HashSet<String> = finished.iter().map(|id| id.to_string()).collect();
    build_morning(lines, priors, &ahead, as_of, &teams, &HashMap::new(), &Positions::default(), &finished)
}

/// San Antonio on its fifth game's morning, ten games left.
fn fifth_morning(lines: &[BoxLine], teams: &[(i64, &str)]) -> Morning {
    built(lines, &priors(), &[("SAS", days(8, 10))], day(8), teams, &[])
}

/// After eight games: the star played four and has missed four, and the bench player's minutes doubled
/// while he was out.
fn star_out() -> (Morning, Vec<NaiveDate>) {
    let mut lines = Vec::new();
    for g in 0..8 {
        if g < 4 {
            lines.push(line(STAR, "SAS", g, 2 * g, 34.0));
        }
        lines.push(line(STARTER, "SAS", g, 2 * g, 30.0));
        lines.push(line(BENCH, "SAS", g, 2 * g, if g < 4 { 12.0 } else { 24.0 }));
    }
    let ahead = days(16, 10);
    (built(&lines, &priors(), &[("SAS", ahead.clone())], day(16), &[], &[]), ahead)
}

/// After eight games, everyone in every one of them.
fn everyone_healthy() -> (Morning, Vec<NaiveDate>) {
    let each = [(STAR, 34.0), (STARTER, 30.0), (BENCH, 12.0)];
    let lines: Vec<BoxLine> =
        (0..8).flat_map(|g| each.map(|(pid, minutes)| line(pid, "SAS", g, 2 * g, minutes))).collect();
    let ahead = days(16, 10);
    (built(&lines, &priors(), &[("SAS", ahead.clone())], day(16), &[], &[]), ahead)
}

fn projected(
    morning: &Morning,
    c: &Coefficients,
    known: Option<(i64, Availability)>,
    note: Option<(i64, RoleNote)>,
) -> IndexMap<i64, Projection> {
    let (known, notes) = (known.into_iter().collect(), note.into_iter().collect());
    project(morning, c, &known, &notes, &HashMap::new(), &HashMap::new())
}

fn back_on(day: NaiveDate) -> Availability {
    Availability { out_now: true, return_date: Some(day), ..Default::default() }
}

fn role(note_id: i64, minutes: f64) -> RoleNote {
    let kind = "role".into();
    RoleNote { note_id, kind, minutes: Some(minutes), usage: None, until_date: None, depends_on: None }
}

/// His team's regulars on the morning: who, and how many games in a row each has missed.
fn regulars(morning: &Morning, team: &str) -> HashSet<(i64, i64, bool)> {
    morning.rosters[team].iter().map(|m| (m.player_id, m.streak, m.pre)).collect()
}

fn chances(p: &Projection) -> Vec<f64> {
    p.games_ahead.iter().map(|g| g.chance).collect()
}

fn minutes(p: &Projection) -> Vec<f64> {
    p.games_ahead.iter().map(|g| g.minutes).collect()
}

#[track_caller]
fn near(ours: f64, expected: f64) {
    assert!((ours - expected).abs() < 1e-9, "{ours} is not {expected}");
}

#[track_caller]
fn all_near(ours: &[f64], expected: &[f64]) {
    assert!(ours.len() == expected.len() && ours.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-9), "{ours:?}");
}

// ---- the morning: who has played, who is missing, and for whom ----------------------------------------

#[test]
fn a_game_is_filed_under_the_regulars_who_sat_it_out() {
    let morning = fifth_morning(&four_games(&[0, 1, 3]), &[]);
    let bench = &morning.players[&BENCH];
    assert_eq!(bench.vacated, [0.0, 0.0, 34.0, 0.0]);
    near(bench.vacated_usage[2], 34.0 * (0.5 + 0.44 * 0.15 + 0.06));
    assert_eq!((bench.streak, bench.team_played, bench.n()), (0, 4, 4));
    // the regulars play twenty minutes or more; the bench player is none
    assert_eq!(regulars(&morning, "SAS"), HashSet::from([(STAR, 0, false), (STARTER, 0, false)]));

    let missed_two = fifth_morning(&four_games(&[0, 1]), &[]);
    assert_eq!(regulars(&missed_two, "SAS"), HashSet::from([(STAR, 2, false), (STARTER, 0, false)]));
    assert_eq!(missed_two.players[&BENCH].vacated, [0.0, 0.0, 34.0, 34.0]);
}

#[test]
fn a_projected_player_is_missing_until_his_first_game() {
    let mut lines = four_games(&[0, 1, 3]);
    lines.extend([line(LATE, "SAS", 2, 4, 28.0), line(LATE, "SAS", 3, 6, 28.0)]);
    let morning = fifth_morning(&lines, &[]);
    assert_eq!(morning.players[&STARTER].vacated, [28.0, 28.0, 34.0, 0.0]);
    assert_eq!((morning.players[&LATE].pre, morning.players[&LATE].n()), (false, 2));

    // one with no game yet waits on the team he is on, and without one he is nowhere
    let mut with_him = priors();
    with_him.insert(WAITING, prior(31.0));
    let ahead = [("SAS", days(8, 10))];
    let morning = built(&four_games(&[0, 1, 3]), &with_him, &ahead, day(8), &[(WAITING, "SAS")], &[]);
    let him = &morning.players[&WAITING];
    assert_eq!((him.pre, him.streak, him.n(), him.team_played), (true, 4, 0, 4));
    assert!(regulars(&morning, "SAS").contains(&(WAITING, 4, true)));
    assert_eq!(morning.players[&STARTER].vacated, [31.0, 31.0, 65.0, 31.0]);
    let nowhere = built(&four_games(&[0, 1, 3]), &with_him, &ahead, day(8), &[], &[]);
    assert!(!nowhere.players.contains_key(&WAITING));
}

#[test]
fn a_traded_player_is_missing_from_the_old_team_until_he_plays_for_the_new_one() {
    let dallas = |on: [i64; 3]| {
        on.into_iter().enumerate().flat_map(|(g, n)| [90, 91].map(|pid| line(pid, "DAL", g as i64, n, 30.0)))
    };
    let left = [line(MOVED, "SAS", 0, 0, 26.0), line(MOVED, "SAS", 1, 2, 26.0)];

    let mut lines = four_games(&[0, 1, 3]);
    lines.extend(dallas([1, 3, 5]).chain(left.clone()).chain([line(MOVED, "DAL", 2, 5, 26.0)]));
    let morning = fifth_morning(&lines, &[]);
    let him = &morning.players[&MOVED];
    assert_eq!((him.team.as_deref(), him.streak, him.current.as_slice()), (Some("DAL"), 0, &[false, false, true][..]));
    // the old team's third game came before his first for the new one, its fourth after
    assert_eq!(morning.players[&STARTER].vacated, [0.0, 0.0, 60.0, 0.0]);
    let on = |team: &str| morning.rosters[team].iter().any(|m| m.player_id == MOVED);
    assert!(on("DAL") && !on("SAS"));

    // traded since his last game, he is out for the new team, which has played twice without him
    let mut lines = four_games(&[0, 1, 3]);
    lines.extend(dallas([1, 3, 7]).chain(left));
    let morning = fifth_morning(&lines, &[(MOVED, "DAL")]);
    assert_eq!(morning.players[&MOVED].team.as_deref(), Some("DAL"));
    assert!(regulars(&morning, "DAL").contains(&(MOVED, 2, false)));
    assert_eq!(morning.players[&90].vacated, [0.0, 26.0, 26.0]);
}

#[test]
fn a_game_of_the_day_is_played_once_it_is_over() {
    let mut lines = four_games(&[0, 1, 3]);
    lines.extend([line(STAR, "SAS", 4, 8, 34.0), line(STARTER, "SAS", 4, 8, 30.0), line(BENCH, "SAS", 4, 8, 14.0)]);
    let ahead = [("SAS", days(8, 10)), ("DAL", vec![day(8), day(9)])];
    let at = |as_of, finished: &[&str]| built(&lines, &priors(), &ahead, as_of, &[], finished);

    let before = at(day(8), &[]);
    assert_eq!((before.players[&BENCH].n(), before.ahead["SAS"].len()), (4, 10));
    // over, it reads as the next morning would for its team; the other's is still to come
    let (after, tomorrow) = (at(day(8), &["SAS4"]), at(day(9), &[]));
    assert_eq!(after.players[&BENCH].minutes, [12.0, 12.0, 22.0, 12.0, 14.0]);
    assert_eq!(after.players[&BENCH].minutes, tomorrow.players[&BENCH].minutes);
    assert_eq!((&after.ahead["SAS"], after.ahead["SAS"][0]), (&tomorrow.ahead["SAS"], day(10)));
    assert_eq!(after.ahead["DAL"], [day(8), day(9)]);
}

// ---- the chance he plays ------------------------------------------------------------------------------

/// Six games' chances for a player who has missed `streak` in a row, on the morning before the first.
fn of(streak: i64, pre: bool, lean: f64, known: Option<Availability>) -> Vec<f64> {
    let (share, as_of) = (BenchShare::FULL, Some(day(9)));
    play_chances(streak, pre, &days(10, 6), lean, &coeffs(), known.as_ref(), as_of, None, None, share, &[], 1.0)
}

#[test]
fn a_healthy_player_and_one_who_is_out_each_follow_their_curve() {
    all_near(&of(0, false, 1.0, None), &[0.9; 6]);
    all_near(&of(0, false, 0.5, None), &[0.45; 6]);
    // never a certainty
    assert!(of(0, false, 2.0, None).iter().all(|c| *c < 1.0));
    all_near(&of(4, false, 1.0, None), &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    all_near(&of(0, true, 1.0, None), &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    // ruled out of the next, he is then a player who has missed one more
    let ruled = Availability { out_next: true, ..Default::default() };
    all_near(&of(0, false, 1.0, Some(ruled)), &[0.0, 0.1, 0.2, 0.3, 0.4, 0.5]);
}

#[test]
fn a_return_date_replaces_the_curve_while_it_can_be_believed() {
    let on = |day, out_next| Some(Availability { out_next, return_date: Some(day), ..Default::default() });
    all_near(&of(4, false, 1.0, on(day(16), true)), &[0.0, 0.0, 0.0, 0.8, 0.8, 0.8]);
    all_near(&of(4, false, 1.1, on(day(16), true)), &[0.0, 0.0, 0.0, 0.88, 0.88, 0.88]);
    // one that has passed, and one left behind on a player who is playing
    all_near(&of(4, false, 1.0, on(day(5), true)), &[0.0, 0.1, 0.2, 0.3, 0.4, 0.5]);
    all_near(&of(0, false, 1.0, on(day(16), false)), &[0.9; 6]);
    // unless a note says he is out now, before any box score does
    all_near(&of(0, false, 1.0, Some(back_on(day(16)))), &[0.0, 0.0, 0.0, 0.8, 0.8, 0.8]);
    let no_date = Availability { out_now: true, ..Default::default() };
    all_near(&of(0, false, 1.0, Some(no_date)), &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    // a season written off is no games, whatever the date
    let gone = Availability { out_for_season: true, return_date: Some(day(12)), ..Default::default() };
    all_near(&of(0, true, 1.0, Some(gone)), &[0.0; 6]);
}

#[test]
fn the_day_on_espns_list_is_believed_as_far_as_such_days_have_held() {
    let c = Coefficients {
        listed_returns: ListedReturns { before: 0.2, before_days: 2.0, short: 0.5, short_days: 2.0 },
        ..coeffs()
    };
    let of = |known: Availability| {
        let (share, as_of) = (BenchShare::FULL, Some(day(9)));
        play_chances(4, false, &days(10, 6), 1.0, &c, Some(&known), as_of, None, None, share, &[], 1.0)
    };
    let listed = Availability { out_next: true, return_date: Some(day(16)), listed: true, ..Default::default() };
    // the game he is ruled out of; four days before and two before; then the day itself, two after and four after
    all_near(&of(listed.clone()), &[0.0, 0.8 * 0.05, 0.8 * 0.1, 0.8 * 0.5, 0.8 * 0.75, 0.8 * 0.875]);
    // a note's day is taken at its word
    all_near(&of(Availability { listed: false, ..listed.clone() }), &[0.0, 0.0, 0.0, 0.8, 0.8, 0.8]);
    // the day a season is written off to, next October: as good as none
    let gone = of(Availability { return_date: Some(day(300)), ..listed });
    assert!(gone.iter().all(|chance| *chance < 1e-9), "{gone:?}");
}

#[test]
fn the_lean_reads_his_projected_games_and_this_seasons_attendance() {
    let c = Coefficients { lean_prior_share: 0.5, lean_attendance: 0.2, ..coeffs() };
    let him = |games: Option<f64>, played: usize| {
        let lines: Vec<BoxLine> = (0..10)
            .flat_map(|g| [STAR, STARTER].map(|pid| line(pid, "SAS", g, 2 * g, 30.0)))
            // the last ones, so that he is not out this morning
            .filter(|l| l.player_id == STARTER || l.game_date >= day(2 * (10 - played as i64)))
            .collect();
        let priors = HashMap::from([(STAR, Prior { games, ..prior(30.0) })]);
        built(&lines, &priors, &[], day(20), &[], &[]).players[&STAR].clone()
    };
    // 0.8 + 0.5 x (0.9 - 0.7) + 0.2 x (1.0 - 0.85), against the curve's 0.8
    near(play_lean(&him(Some(82.0 * 0.9), 10), &c), 0.93 / 0.8);
    near(play_lean(&him(Some(82.0 * 0.5), 5), &c), (0.8 - 0.1 - 0.2 * 0.35) / 0.8);
    // a projection with no games says nothing of them, which is not the same as none
    near(play_lean(&him(None, 10), &c), 0.83 / 0.8);
    assert!(play_lean(&him(Some(0.0), 10), &c) < play_lean(&him(None, 10), &c));
    near(play_lean(&PlayerState { prior: None, ..him(None, 10) }, &c), 1.0);
}

// ---- his minutes --------------------------------------------------------------------------------------

#[test]
fn a_bench_players_minutes_move_with_the_minutes_missing_around_him() {
    let morning = fifth_morning(&four_games(&[0, 1, 3]), &[]);
    let c = Coefficients { situation_slope: 0.1, ..coeffs() };
    let at = |pid: i64, missing| {
        let state = &morning.players[&pid];
        minutes_for(role_of(state, &c).as_ref(), state, missing, &c, None)
    };
    // 14.5 a game with 8.5 missing in them
    near(at(BENCH, Some(34.0)), 14.5 + 0.1 * (34.0 - 8.5));
    near(at(BENCH, Some(0.0)), 14.5 - 0.1 * 8.5);
    near(at(BENCH, None), 14.5);
    // a starter hardly gains, and nobody plays more than the most or less than none
    assert!(at(STARTER, Some(34.0)) - at(STARTER, Some(0.0)) < 0.3 * (at(BENCH, Some(34.0)) - at(BENCH, Some(0.0))));
    assert_eq!((at(BENCH, Some(900.0)), at(BENCH, Some(-900.0))), (MAX_MINUTES, 0.0));
}

#[test]
fn newer_games_and_the_projection_count_as_the_coefficients_say() {
    let lines: Vec<BoxLine> = [10.0, 10.0, 30.0, 30.0]
        .iter()
        .enumerate()
        .map(|(g, m)| line(BENCH, "SAS", g as i64, 2 * g as i64, *m))
        .collect();
    let morning = fifth_morning(&lines, &[]);
    let state = &morning.players[&BENCH];
    let at = |c: Coefficients, game| minutes_for(role_of(state, &c).as_ref(), state, None, &c, game);
    near(at(Coefficients { minutes_half_life: 1.0, ..coeffs() }, None), (1.25 + 2.5 + 15.0 + 30.0) / 1.875);
    // projected for 12: at four games' weight, and at a quarter of one for the next game alone
    let c = Coefficients { minutes_prior_games: 4.0, ..coeffs() };
    near(at(c.clone(), None), (20.0 * 4.0 + 12.0 * 4.0) / 8.0);
    let c = Coefficients { near_prior_games: Some(0.25), near_prior_half_life: 5.0, ..c };
    near(at(c.clone(), Some(0)), (20.0 * 4.0 + 12.0 * 0.25) / 4.25);
    assert!((at(c.clone(), Some(60)) - at(c, None)).abs() < 1e-2);
}

// ---- what he does per minute --------------------------------------------------------------------------

#[test]
fn each_stat_leans_on_this_season_by_its_own_weight() {
    // projected as everyone here, and doing twice the rebounds and steals over 400 minutes
    let mut lines: Vec<BoxLine> = (0..10).map(|g| line(STAR, "SAS", g, 2 * g, 40.0)).collect();
    for l in &mut lines {
        l.stats[REB] *= 2.0;
        l.stats[STL] *= 2.0;
    }
    let mut c = coeffs();
    c.volume_weights[STL] = 1200.0;
    let rates = |c: &Coefficients, ages: &HashMap<i64, f64>| {
        let ahead = HashMap::from([("SAS".to_string(), days(20, 5))]);
        let (none, positions) = (HashSet::new(), Positions::default());
        let morning = build_morning(&lines, &priors(), &ahead, day(20), &IndexMap::new(), ages, &positions, &none);
        projected(&morning, c, None, None)[&STAR].rates
    };
    let season = rates(&c, &HashMap::new());
    // halfway to this season's rebounds, a quarter of the way to its steals
    near(season[REB], 0.2 * 1.5);
    near(season[STL], 0.03 * 1.25);
    near(season[AST], 0.15);
    // a young player grows in everything but turnovers
    c.development.insert("u22".into(), 0.06);
    let young = rates(&c, &HashMap::from([(STAR, 21.0)]));
    near(young[AST], 0.15 * 1.06);
    near(young[TOV], season[TOV]);
    assert_eq!(rates(&c, &HashMap::from([(STAR, 30.0)])), season);
}

// ---- the projection -----------------------------------------------------------------------------------

#[test]
fn a_fill_ins_line_is_the_big_one_until_the_star_is_back() {
    let (morning, days) = star_out();
    let known = Availability { out_next: true, return_date: Some(days[4]), ..Default::default() };
    let out = projected(&morning, &moved_by_absences(), Some((STAR, known)), None);
    let (star, bench) = (&out[&STAR], &out[&BENCH]);

    all_near(&chances(star), &[0.0, 0.0, 0.0, 0.0, 0.8, 0.8, 0.8, 0.8, 0.8, 0.8]);
    near(star.games, 4.8);
    assert_eq!(star.parts.known.as_ref().unwrap().return_date, Some(days[4]));
    // 34 minutes come back four nights in five
    let (before, after) = (&bench.games_ahead[0], &bench.games_ahead[4]);
    near(before.minutes - after.minutes, 0.3 * 34.0 * 0.8);
    assert!(before.usage > after.usage);
    let runs = compress(&bench.games_ahead);
    assert_eq!(
        runs.iter().map(|run| (run.0, run.1, run.2)).collect::<Vec<_>>(),
        [(days[0], days[3], 4), (days[4], days[9], 6),]
    );

    // any stretch of days is priced from the games in it: this week he is worth more a game than after
    assert_eq!(star.window(days[0], days[3]), (0.0, [0.0; 12]));
    let (games, totals) = star.window(days[0], days[9]);
    near(games, star.games);
    near(totals[PTS], star.per_game[PTS] * star.games);
    let ((now, first), (later, rest)) = (bench.window(days[0], days[3]), bench.window(days[4], days[9]));
    near(now, 3.6);
    assert!(first[PTS] / now > bench.per_game[PTS] && bench.per_game[PTS] > rest[PTS] / later);
}

#[test]
fn a_league_where_nothing_changed_expects_what_it_has_seen() {
    let each = [(0, 34.0), (1, 30.0), (2, 26.0), (3, 12.0)];
    let teams = [("SAS", 10), ("DAL", 20)];
    let players = || teams.into_iter().flat_map(|(team, base)| each.map(|(i, m)| (team, base + i, m)));
    let lines: Vec<BoxLine> =
        (0..6).flat_map(|g| players().map(move |(team, pid, m)| line(pid, team, g, 2 * g, m))).collect();
    let priors = players().map(|(_, pid, m)| (pid, prior(m))).collect();
    let morning = built(&lines, &priors, &teams.map(|(team, _)| (team, days(12, 8))), day(12), &[], &[]);

    // nobody has missed a game and one in ten will: across the league that is the drift, taken out
    let looks = outlooks(&morning, &coeffs(), &HashMap::new(), &HashMap::new(), &HashMap::new());
    let gaps: Vec<f64> = looks.values().map(|look| look.average(&look.missing).unwrap()).collect();
    near(gaps.iter().sum::<f64>() / gaps.len() as f64, 0.0);
    let out = projected(&morning, &Coefficients { situation_slope: 0.1, ..coeffs() }, None, None);
    assert!((out[&13].minutes - 12.0).abs() < 0.5);
    near(out[&10].games, 7.2);
}

#[test]
fn a_season_written_off_or_over_is_no_games_and_still_a_line() {
    let (morning, _) = star_out();
    let gone = Availability { out_for_season: true, ..Default::default() };
    let out = projected(&morning, &moved_by_absences(), Some((STAR, gone)), None);
    let star = &out[&STAR];
    assert!(star.games == 0.0 && star.minutes > 30.0 && star.per_game[PTS] > 15.0);
    assert!(star.parts.known.as_ref().unwrap().out_for_season);
    // the fill-in keeps the big line all the way
    assert_eq!(compress(&out[&BENCH].games_ahead).len(), 1);

    let over = built(&four_games(&[0, 1, 3]), &priors(), &[("SAS", Vec::new())], day(8), &[], &[]);
    let starter = &projected(&over, &coeffs(), None, None)[&STARTER];
    assert!(starter.games == 0.0 && starter.games_ahead.is_empty() && starter.minutes == 30.0);
    near(starter.per_game[REB], 6.0);
}

// ---- a note on his role -------------------------------------------------------------------------------

#[test]
fn a_return_date_takes_games_and_not_skill_and_gives_his_teammates_minutes() {
    let (morning, days) = everyone_healthy();
    let plain = projected(&morning, &moved_by_absences(), None, None);
    let out = projected(&morning, &moved_by_absences(), Some((STAR, back_on(days[4]))), None);
    near(plain[&STAR].games, 9.0);
    near(out[&STAR].games, 4.8);
    assert_eq!(out[&STAR].rates, plain[&STAR].rates);
    assert!(minutes(&out[&BENCH])[0] > minutes(&plain[&BENCH])[0] + 5.0);
}

#[test]
fn minutes_on_a_note_replace_the_models_while_its_teammate_is_out() {
    let (morning, days) = everyone_healthy();
    let c = moved_by_absences();
    let known = Some((STAR, back_on(days[4])));
    let note = RoleNote { usage: Some(1.2), depends_on: Some(STAR), ..role(9, 30.0) };
    let plain = projected(&morning, &c, known.clone(), None);
    let out = projected(&morning, &c, known, Some((BENCH, note)));
    let (games, model) = (&out[&BENCH].games_ahead, minutes(&plain[&BENCH]));

    assert!(games[..4].iter().all(|g| (g.minutes, g.usage) == (30.0, 1.2)));
    // from the day he is expected back it holds by the chance he is not: a fifth, then a twenty-fifth
    near(games[4].minutes, 0.2 * 30.0 + 0.8 * model[4]);
    near(games[5].minutes, 0.04 * 30.0 + 0.96 * model[5]);
    assert!((games[9].minutes - model[9]).abs() < 0.01);
    assert_eq!(chances(&out[&BENCH]), chances(&plain[&BENCH]));
    assert!(out[&BENCH].minutes > plain[&BENCH].minutes + 2.0);
    let part = out[&BENCH].parts.note.as_ref().expect("the note is named on his row");
    assert_eq!((part.id, part.depends_on, part.through), (9, Some(STAR), Some(days[3])));
    assert!((part.games - 4.2).abs() < 0.06);
    assert!(plain[&BENCH].parts.note.is_none() && out[&STARTER].parts.note.is_none());
    // his usage on it moves what he does with the ball
    let (played, line) = out[&BENCH].window(days[0], days[3]);
    near(line[PTS] / played, out[&BENCH].rates[PTS] * 30.0 * 1.2);
}

#[test]
fn a_limit_runs_to_its_date_and_a_note_on_another_teams_player_depends_on_nothing() {
    let (morning, days) = everyone_healthy();
    let c = moved_by_absences();
    let limit = RoleNote { until_date: Some(days[2]), ..role(4, 24.0) };
    let star = &projected(&morning, &c, None, Some((STAR, limit)))[&STAR];
    let after = minutes(star);
    assert!(after[..3].iter().all(|m| *m == 24.0) && after[3..].iter().all(|m| (m - 34.0).abs() < 1.0), "{after:?}");
    assert_eq!(compress(&star.games_ahead).iter().map(|run| run.2).collect::<Vec<_>>(), [3, 7]);
    // his share of the offense was not on it: the model's own
    assert_eq!(star.games_ahead[0].usage, projected(&morning, &c, None, None)[&STAR].games_ahead[0].usage);

    let elsewhere = RoleNote { depends_on: Some(999), ..role(5, 20.0) };
    assert_eq!(minutes(&projected(&morning, &c, None, Some((BENCH, elsewhere)))[&BENCH]), [20.0; 10]);
}

// ---- the timeline as it is stored ---------------------------------------------------------------------

#[test]
fn alike_games_are_one_run_and_a_change_starts_another() {
    let games: Vec<GameAhead> = (0..6)
        .map(|i| GameAhead {
            day: day(i),
            chance: if i < 3 { 0.9 } else { 0.5 },
            minutes: 30.0 + 0.1 * i as f64,
            usage: 1.0,
        })
        .collect();
    assert_eq!(compress(&games), [Run(day(0), day(2), 3, 0.9, 30.1, 1.0), Run(day(3), day(5), 3, 0.5, 30.4, 1.0)]);
}
