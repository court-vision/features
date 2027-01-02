//! A small made-up league from its facts to prices: four teams that play every day but Mondays, last season's games and
//! forty of this one's, and forty to come.

use std::collections::HashSet;

use baseball::chance::{Standing, NAMED};
use baseball::coefficients::bundled;
use baseball::facts::{Facts, Game, Player, PlayerGame, Projection, Word};
use baseball::history::Past;
use baseball::service::{Model, State};
use baseball::state::{build, Built, Work};
use baseball::stats::{at, Kind, Stored};
use baseball::Baseball;
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use serde_json::json;
use sport::{Scoring, SeasonLine, Source};

const TEAMS: [&str; 4] = ["LAD", "SF", "NYY", "BOS"];
/// Games of a season, and how many of this one's are over.
const GAMES: usize = 80;
const PLAYED: usize = 40;

/// Everybody on a team, by his number: one who plays every day, one who plays every other, the rotation, the
/// closer, and one with the first team who hits every day and starts in the rotation's last place.
const REGULAR: i64 = 1;
const HALF: i64 = 2;
const ROTATION: [i64; 5] = [11, 12, 13, 14, 15];
const CLOSER: i64 = 21;
const BOTH: i64 = 100 + ROTATION[4];

fn id(team: usize, number: i64) -> i64 {
    (team as i64 + 1) * 100 + number
}

/// The day of a season's game `n`.
fn day(season: i16, n: usize) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(season.into(), 4, 1).unwrap();
    first.iter_days().filter(|day| day.weekday() != Weekday::Mon).nth(n).unwrap()
}

/// The morning of the first game to come.
fn now() -> DateTime<Utc> {
    day(2026, PLAYED).and_hms_opt(15, 0, 0).unwrap().and_utc()
}

fn line(of: serde_json::Value) -> Stored {
    serde_json::from_value(of).unwrap()
}

/// So many games of a regular's.
fn bat(games: f64) -> serde_json::Value {
    json!({"g": games, "pa": 4.4 * games, "1b": 0.65 * games, "2b": 0.2 * games, "hr": 0.15 * games,
           "r": 0.55 * games, "rbi": 0.55 * games, "bb": 0.4 * games, "so": games, "sb": 0.1 * games})
}

fn starts(starts: f64) -> serde_json::Value {
    json!({"p_g": starts, "gs": starts, "tbf": 24.0 * starts, "outs": 17.0 * starts, "k": 6.0 * starts, "pitches": 92.0 * starts,
           "p_h": 5.2 * starts, "p_bb": 1.8 * starts, "p_hr": 0.8 * starts, "p_r": 2.6 * starts, "er": 2.4 * starts,
           "w": 0.35 * starts, "l": 0.3 * starts, "qs": 0.5 * starts})
}

fn relieves(games: f64) -> serde_json::Value {
    json!({"p_g": games, "tbf": 4.1 * games, "outs": 3.0 * games, "k": 1.2 * games, "pitches": 16.0 * games,
           "p_h": 0.8 * games, "p_bb": 0.3 * games, "p_r": 0.35 * games, "er": 0.33 * games, "sv": 0.6 * games})
}

fn joined(a: serde_json::Value, b: serde_json::Value) -> Stored {
    let all = [a, b].into_iter().flat_map(|part| part.as_object().unwrap().clone());
    line(all.collect())
}

/// What everybody of a team did in its game `n`.
fn did(team: usize, n: usize) -> Vec<(i64, Stored)> {
    let mut did = vec![(id(team, REGULAR), line(bat(1.0)))];
    if n.is_multiple_of(2) {
        did.push((id(team, HALF), line(bat(1.0))));
    }
    if n.is_multiple_of(3) {
        did.push((id(team, CLOSER), line(relieves(1.0))));
    }
    let starter = id(team, ROTATION[n % 5]);
    match (team, starter == BOTH) {
        (0, true) => did.push((BOTH, joined(bat(1.0), starts(1.0)))),
        _ => did.push((starter, line(starts(1.0)))),
    }
    if team == 0 && starter != BOTH {
        did.push((BOTH, line(bat(1.0))));
    }
    did
}

fn game(season: i16, n: usize, home: usize, away: usize) -> Game {
    Game {
        id: i64::from(season) * 1000 + n as i64 * 10 + home as i64,
        season,
        day: day(season, n),
        starts_at: Some(day(season, n).and_hms_opt(23, 0, 0).unwrap().and_utc()),
        home_team: TEAMS[home].into(),
        away_team: TEAMS[away].into(),
        status: if season < 2026 || n < PLAYED { 3 } else { 1 },
    }
}

fn facts() -> Facts {
    let mut facts = Facts::default();
    for (season, n) in (0..GAMES).flat_map(|n| [(2025, n), (2026, n)]) {
        for (home, away) in [(0, 1), (2, 3)] {
            let game = game(season, n, home, away);
            for team in [home, away].into_iter().filter(|_| game.status == 3) {
                facts.player_games.extend(did(team, n).into_iter().map(|(player_id, line)| PlayerGame {
                    player_id,
                    game_id: game.id,
                    team: TEAMS[team].into(),
                    line,
                }));
            }
            facts.games.push(game);
        }
    }
    let left = (GAMES - PLAYED) as f64;
    for (team, code) in TEAMS.iter().enumerate() {
        let mut add = |number: i64, position: &str, slots: &[i16], projection: Stored| {
            facts.players.push(Player {
                id: id(team, number),
                position: position.into(),
                eligible_slots: slots.to_vec(),
                team: Some(code.to_string()),
                injury_status: Some("ACTIVE".into()),
            });
            facts.projections.push(Projection { player_id: id(team, number), line: projection });
        };
        add(REGULAR, "SS", &[4, 6, 12, 16], line(bat(left)));
        add(HALF, "LF", &[5, 8, 12, 16], line(bat(left / 2.0)));
        for number in ROTATION {
            match id(team, number) == BOTH {
                true => add(number, "DH", &[11, 12, 13, 14, 16], joined(bat(left), starts(left / 5.0))),
                false => add(number, "SP", &[13, 14, 16], line(starts(left / 5.0))),
            }
        }
        add(CLOSER, "RP", &[13, 15, 16], line(relieves(left / 3.0)));
    }
    facts.player_games.sort_by_key(|row| row.game_id);
    facts
}

fn built(facts: &Facts) -> Built {
    build(facts, now(), &bundled().unwrap()).expect("there is a season")
}

fn work(built: &Built, id: i64, kind: Kind) -> &Work {
    built.players[&id].work[kind as usize].as_ref().unwrap()
}

/// His chances to come in from the bullpen, or to hit, and to start.
fn chances(built: &Built, id: i64, kind: Kind) -> [Vec<f64>; 2] {
    [0, 1].map(|i| work(built, id, kind).days.iter().map(|(_, by)| by[i]).collect())
}

fn status(facts: &mut Facts, id: i64, to: &str) {
    facts.players.iter_mut().find(|p| p.id == id).unwrap().injury_status = Some(to.into());
}

fn sum(of: &[f64]) -> f64 {
    of.iter().sum()
}

#[test]
fn it_prices_the_games_still_to_come() {
    let state = built(&facts());
    assert_eq!((state.season, state.as_of), (2026, day(2026, PLAYED)));
    let days: Vec<NaiveDate> = (PLAYED..GAMES).map(|n| day(2026, n)).collect();
    assert_eq!((&state.nights["SF"], state.games["SF"]), (&days, GAMES - PLAYED));
    let his: Vec<NaiveDate> = work(&state, id(1, REGULAR), Kind::Hitter).days.iter().map(|(day, _)| *day).collect();
    assert_eq!(his, days);
    assert!(state.players[&id(1, REGULAR)].work[Kind::Pitcher as usize].is_none());
    assert!(build(&Facts::default(), now(), &bundled().unwrap()).is_none());
}

#[test]
fn a_game_called_off_holds_nobody_up() {
    let mut facts = facts();
    facts.games.iter_mut().find(|g| g.day == day(2026, PLAYED - 5)).unwrap().status = 1;
    assert_eq!(built(&facts).as_of, day(2026, PLAYED));
}

#[test]
fn a_season_that_is_over_has_no_days_and_still_a_worth() {
    let mut facts = facts();
    facts.games.retain(|g| g.status == 3);
    facts.projections.clear();
    let state = built(&facts);
    assert!(state.nights.is_empty());
    assert_eq!(state.as_of, day(2026, PLAYED - 1) + Duration::days(1));
    let regular = work(&state, id(0, REGULAR), Kind::Hitter);
    assert!(regular.days.is_empty() && regular.typical()[at(Kind::Hitter, "pa")] > 3.5, "{regular:?}");
    let starter = work(&state, id(0, ROTATION[0]), Kind::Pitcher);
    assert!(starter.typical()[at(Kind::Pitcher, "outs")] > 12.0, "{starter:?}");
}

#[test]
fn he_plays_as_often_as_he_has_and_does_what_he_has_done() {
    let state = built(&facts());
    let [regular, _] = chances(&state, id(1, REGULAR), Kind::Hitter);
    let [half, _] = chances(&state, id(1, HALF), Kind::Hitter);
    let [closer, _] = chances(&state, id(1, CLOSER), Kind::Pitcher);
    assert!(regular[0] > 0.9 && sum(&regular) > 32.0, "{regular:?}");
    assert!((14.0..26.0).contains(&sum(&half)), "{half:?}");
    assert!((9.0..18.0).contains(&sum(&closer)), "{closer:?}");
    let line = work(&state, id(1, REGULAR), Kind::Hitter).typical();
    assert!((4.0..4.7).contains(&line[at(Kind::Hitter, "pa")]) && (0.12..0.18).contains(&line[at(Kind::Hitter, "hr")]));
    let line = work(&state, id(1, CLOSER), Kind::Pitcher).typical();
    assert!((0.4..0.7).contains(&line[at(Kind::Pitcher, "sv")]) && line[at(Kind::Pitcher, "gs")] < 0.05, "{line:?}");
}

#[test]
fn a_starter_has_a_turn() {
    let state = built(&facts());
    // the first of the rotation starts the next game, and the fifth after it
    let [_, first] = chances(&state, id(1, ROTATION[0]), Kind::Pitcher);
    assert!(first[0] > 0.5 && first[1] < first[0] / 2.0 && first[2] < 0.1, "{first:?}");
    assert!(first[5] > 0.3 && first[3] < 0.1, "{first:?}");
    assert!((6.0..10.0).contains(&sum(&first)), "{}", sum(&first));
    // each is counted by himself, and the five come to one starter a game
    let all: f64 = ROTATION.iter().map(|n| sum(&chances(&state, id(1, *n), Kind::Pitcher)[1])).sum();
    assert!((0.9..1.1).contains(&(all / (GAMES - PLAYED) as f64)), "{all}");
}

#[test]
fn he_may_have_missed_the_second_game_of_a_day() {
    let mut facts = facts();
    // the last two games were played on one day, and he played in the first of them alone
    let (day_of_both, last) = (day(2026, PLAYED - 2), day(2026, PLAYED - 1));
    let second: HashSet<i64> = facts.games.iter().filter(|g| g.day == last).map(|g| g.id).collect();
    for game in facts.games.iter_mut().filter(|g| second.contains(&g.id)) {
        (game.day, game.starts_at) =
            (day_of_both, game.starts_at.map(|at| at - (last - day_of_both) + Duration::hours(3)));
    }
    let him = id(1, REGULAR);
    facts.player_games.retain(|row| row.player_id != him || !second.contains(&row.game_id));
    let past = Past::of(&facts);
    let his = past.season(2026, &past.did[&(him, Kind::Hitter)], "SF");
    assert_eq!((his.len(), his[PLAYED - 1].0, his[PLAYED - 1].1.is_none()), (PLAYED, day_of_both, true));
    assert!(his[PLAYED - 2].1.is_some());
}

#[test]
fn a_starter_has_no_line_on_a_day_that_is_not_his_and_that_is_an_answer() {
    let mut facts = facts();
    let (arm, next) = (id(1, ROTATION[0]), day(2026, PLAYED));
    let game = facts.games.iter().find(|g| g.status == 1 && g.home_team == "LAD").map(|g| g.id).unwrap();
    facts.starters = vec![Word { game_id: game, player_id: arm, status: Some("NOTSTARTING".into()) }];
    let model = std::sync::Arc::new(Model::bundled().unwrap());
    let state = State { version: 1, built_at: now().naive_utc(), built: built(&facts), model };
    let baseball = Baseball { state: &state };
    let known = |who: i64, on: NaiveDate| (baseball.line_on(who, on, 1).is_some(), baseball.knows(who, on));
    assert_eq!((known(arm, next), known(arm, day(2026, PLAYED + 1))), ((false, true), (true, true)));
    // nothing is known of a day his team doesn't play, nor of somebody it has never seen
    assert_eq!((known(arm, day(2026, 0)), known(-1, next)), ((false, false), (false, false)));
}

#[test]
fn whom_espn_names_starts() {
    let mut facts = facts();
    let next: Vec<i64> = facts.games.iter().filter(|g| g.status == 1 && g.home_team == "LAD").map(|g| g.id).collect();
    let word =
        |game: i64, number, status: &str| Word { game_id: game, player_id: id(1, number), status: Some(status.into()) };
    // he is moved back a day, and the one after him up
    facts.starters = vec![word(next[0], ROTATION[1], "PROBABLE"), word(next[1], ROTATION[0], "PROBABLE")];
    let state = built(&facts);
    let of = |state: &Built, n: usize| chances(state, id(1, ROTATION[n]), Kind::Pitcher)[1].clone();
    assert!((of(&state, 1)[0] - NAMED).abs() < 1e-9 && of(&state, 0)[1] > 0.9, "{:?}", of(&state, 1));
    assert!(of(&state, 0)[0] <= 1.0 - NAMED + 1e-9 && of(&state, 1)[1] < 0.05);
    // named for the second game, and nobody for the first: he doesn't start both
    facts.starters = vec![word(next[1], ROTATION[0], "PROBABLE")];
    let second = of(&built(&facts), 0);
    assert!(second[0] <= 1.0 - NAMED + 1e-9 && second[1] > 0.9, "{second:?}");
    // named, and then scratched: it isn't his, whoever's it is, and he hasn't had his turn yet on the day after
    facts.starters = vec![];
    let turn = of(&built(&facts), 0);
    facts.starters = vec![word(next[0], ROTATION[0], "NOTSTARTING")];
    let scratched = of(&built(&facts), 0);
    assert!(scratched[0] == 0.0 && scratched[1] > 3.0 * turn[1], "{turn:?} {scratched:?}");
    // named while he is still on the injured list: he comes off it for that game, and no sooner
    facts.starters = vec![word(next[2], ROTATION[1], "PROBABLE")];
    status(&mut facts, id(1, ROTATION[1]), "OUT");
    let back = of(&built(&facts), 1);
    assert!(back[..2] == [0.0, 0.0] && (back[2] - NAMED).abs() < 1e-9 && back[3] < 0.05 && back[7] > 0.3, "{back:?}");
}

#[test]
fn one_called_up_to_start_is_priced() {
    let mut facts = facts();
    let him = id(1, ROTATION[0]);
    facts.player_games.retain(|row| row.player_id != him);
    facts.projections.retain(|p| p.player_id != him);
    assert!(!built(&facts).players.contains_key(&him));
    let next = facts.games.iter().find(|g| g.status == 1 && g.home_team == "LAD").unwrap().id;
    facts.starters = vec![Word { game_id: next, player_id: him, status: Some("PROBABLE".into()) }];
    let state = built(&facts);
    let [_, starts] = chances(&state, him, Kind::Pitcher);
    assert!((starts[0] - NAMED).abs() < 1e-9, "{starts:?}");
    let (line, _) = work(&state, him, Kind::Pitcher).on(day(2026, PLAYED)).unwrap();
    assert!((9.0..19.0).contains(&line[at(Kind::Pitcher, "outs")]) && line[at(Kind::Pitcher, "k")] > 1.0, "{line:?}");
}

#[test]
fn before_any_game_is_read_the_league_is_as_espn_projects_it() {
    let mut facts = facts();
    facts.player_games.clear();
    facts.games.retain(|game| game.season == 2026);
    facts.games.iter_mut().for_each(|game| game.status = 1);
    let state = build(&facts, day(2026, 0).and_hms_opt(15, 0, 0).unwrap().and_utc(), &bundled().unwrap()).unwrap();
    let line = work(&state, id(1, REGULAR), Kind::Hitter).typical();
    assert!((3.8..4.8).contains(&line[at(Kind::Hitter, "pa")]), "{line:?}");
    assert!((0.1..0.2).contains(&line[at(Kind::Hitter, "hr")]), "{line:?}");
}

#[test]
fn one_who_is_out_comes_back_when_espn_says() {
    let mut facts = facts();
    let him = id(1, REGULAR);
    status(&mut facts, him, "OUT");
    // hurt yesterday, and ESPN has said nothing yet of how long: ten days at the least
    let state = built(&facts);
    let [chance, _] = chances(&state, him, Kind::Hitter);
    assert!(work(&state, him, Kind::Hitter).out);
    let back = chance.iter().position(|chance| *chance > 0.0).unwrap();
    assert!((day(2026, PLAYED + back) - day(2026, PLAYED - 1)).num_days() == 10, "{chance:?}");
    assert!(chance[back] > 0.7, "{chance:?}");
    // ESPN takes three quarters of his games away
    let left = facts.projections.iter_mut().find(|p| p.player_id == him).unwrap();
    left.line = line(bat(10.0));
    let [chance, _] = chances(&built(&facts), him, Kind::Hitter);
    let back = chance.iter().position(|chance| *chance > 0.0).unwrap();
    assert!((27..32).contains(&back), "{chance:?}");
    // all of them: he is out for the season, and is still the player he was
    facts.projections.iter_mut().find(|p| p.player_id == him).unwrap().line = Stored::default();
    let state = built(&facts);
    assert_eq!(sum(&chances(&state, him, Kind::Hitter)[0]), 0.0);
    assert!(work(&state, him, Kind::Hitter).typical()[at(Kind::Hitter, "pa")] > 3.5);
}

#[test]
fn one_who_is_day_to_day_plays_less_for_a_while() {
    let mut facts = facts();
    let him = id(1, REGULAR);
    let [fit, _] = chances(&built(&facts), him, Kind::Hitter);
    status(&mut facts, him, "DAY_TO_DAY");
    let [hurt, _] = chances(&built(&facts), him, Kind::Hitter);
    assert!((hurt[0] / fit[0] - 0.5).abs() < 1e-9 && hurt[2] > hurt[0] && hurt[6] == fit[6]);
}

#[test]
fn a_day_can_have_two_games() {
    let mut facts = facts();
    // the fourth game to come is played on the day of the third
    let (third, fourth) = (day(2026, PLAYED + 2), day(2026, PLAYED + 3));
    for game in facts.games.iter_mut().filter(|g| g.day == fourth) {
        (game.day, game.starts_at) = (third, game.starts_at.map(|at| at - (fourth - third) - Duration::hours(5)));
    }
    let state = built(&facts);
    assert_eq!((state.nights["SF"].len(), state.games["SF"]), (GAMES - PLAYED - 1, GAMES - PLAYED));
    let (_, both) = work(&state, id(1, REGULAR), Kind::Hitter).on(third).unwrap();
    assert!((1.7..2.0).contains(&both), "{both}");
    assert!(work(&state, id(1, REGULAR), Kind::Hitter).on(fourth).is_none());
}

#[test]
fn a_day_whose_game_is_over_is_still_one_of_the_teams_days() {
    let mut facts = facts();
    let today = day(2026, PLAYED);
    let over = |g: &&mut Game| g.day == today && g.home_team == "LAD";
    for game in facts.games.iter_mut().filter(over) {
        game.status = 3;
    }
    let state = built(&facts);
    // SF played there, and BOS plays tonight
    assert_eq!((state.nights["SF"][0], state.games["SF"]), (today, GAMES - PLAYED - 1));
    assert_eq!((state.nights["BOS"][0], state.games["BOS"]), (today, GAMES - PLAYED));
    // nothing of his is left of it
    assert!(work(&state, id(1, REGULAR), Kind::Hitter).on(today).is_none());
    // yesterday's are over for good
    assert_eq!(state.nights["SF"].len(), GAMES - PLAYED);
}

#[test]
fn one_who_hits_and_pitches_has_a_day_of_each() {
    let state = built(&facts());
    let [hits, _] = chances(&state, BOTH, Kind::Hitter);
    let [relieves, starts] = chances(&state, BOTH, Kind::Pitcher);
    // his turn is the fifth game from here
    assert!(hits[4] > 0.9 && starts[4] > 0.4 && starts[0] < 0.1 && sum(&relieves) < 1.0, "{starts:?} {relieves:?}");
}

#[test]
fn one_nobody_has_seen_is_what_espn_says() {
    let mut facts = facts();
    let him = id(1, REGULAR);
    facts.player_games.retain(|row| row.player_id != him);
    let state = built(&facts);
    let line = work(&state, him, Kind::Hitter).typical();
    assert!((3.8..4.8).contains(&line[at(Kind::Hitter, "pa")]), "{line:?}");
    assert!((0.1..0.2).contains(&line[at(Kind::Hitter, "hr")]), "{line:?}");
    // ESPN expects nothing of him either: nothing is known of him
    facts.projections.retain(|p| p.player_id != him);
    assert!(!built(&facts).players.contains_key(&him));
}

/// What a draft is told of a player's rest of the season, as the kind he is.
fn season(facts: &Facts, id: i64, kind: Kind) -> Option<SeasonLine> {
    let model = std::sync::Arc::new(Model::bundled().unwrap());
    let state = State { version: 1, built_at: now().naive_utc(), built: built(facts), model };
    let all = Baseball { state: &state }.seasons("2026");
    all.into_iter().find(|s| s.player_id == id && s.kind == kind as usize)
}

#[test]
fn a_season_is_halfway_between_espns_word_and_ours() {
    let (him, mut facts) = (id(1, REGULAR), facts());
    // ESPN has him play 30 of the 40 games, with a homer in each
    let said = facts.projections.iter_mut().find(|p| p.player_id == him).unwrap();
    let mut less = bat(30.0);
    less["hr"] = json!(30.0);
    said.line = line(less);
    let state = built(&facts);
    let work = work(&state, him, Kind::Hitter);
    let ours = sum(&work.days.iter().map(|(_, by)| by[0]).collect::<Vec<_>>());
    let season = season(&facts, him, Kind::Hitter).unwrap();
    assert_eq!((season.team.as_deref(), season.position.as_str()), (Some("SF"), "SS"));
    assert!((season.games - (ours + 30.0) / 2.0).abs() < 1e-9, "{} and {ours}", season.games);
    let homers = season.line["hr"] * season.games;
    let our_homers = work.lines[0].1[at(Kind::Hitter, "hr")] * ours;
    assert!((homers - (our_homers + 30.0) / 2.0).abs() < 1e-9, "{homers} and {our_homers}");
    // one it says nothing of is ours alone
    facts.projections.retain(|p| p.player_id != him);
    let alone = self::season(&facts, him, Kind::Hitter).unwrap();
    assert!(alone.games > 30.0 && alone.line["hr"] < 0.3, "{alone:?}");
}

#[test]
fn one_nobody_has_signed_has_a_season_and_no_nights() {
    let (him, mut facts) = (id(1, REGULAR), facts());
    facts.players.iter_mut().find(|p| p.id == him).unwrap().team = None;
    assert!(!built(&facts).players.contains_key(&him));
    let season = season(&facts, him, Kind::Hitter).unwrap();
    // as if he had a team's games to play
    assert!(season.team.is_none() && season.games > 30.0, "{season:?}");
    // and nobody has one in a season that isn't the one under way
    let model = std::sync::Arc::new(Model::bundled().unwrap());
    let state = State { version: 1, built_at: now().naive_utc(), built: built(&facts), model };
    assert!(Baseball { state: &state }.seasons("2027").is_empty());
}

/// ESPN lists a few who changed trades under the old one.
#[test]
fn one_listed_only_as_a_pitcher_hits_when_espn_projects_that_he_does() {
    let (mut facts, one) = (facts(), id(0, REGULAR));
    let before = work(&built(&facts), one, Kind::Hitter).clone();
    facts.players.iter_mut().find(|p| p.id == one).unwrap().eligible_slots = vec![13, 14, 16, 17];
    let now = built(&facts);
    assert_eq!(work(&now, one, Kind::Hitter).days, before.days);
    assert!(now.players[&one].work[Kind::Pitcher as usize].is_none(), "he has never pitched");

    facts.projections.retain(|p| p.player_id != one);
    assert!(!built(&facts).players.contains_key(&one), "only his slots say what he does then");
}

#[test]
fn a_two_way_players_games_at_bat_are_told_by_his_plate_appearances() {
    let mut facts = facts();
    let whole = season(&facts, BOTH, Kind::Hitter).unwrap();
    // ESPN gives them no games, and everything else
    let him = facts.projections.iter_mut().find(|p| p.player_id == BOTH).unwrap();
    let mut said = bat(40.0);
    said.as_object_mut().unwrap().remove("g");
    him.line = joined(said, starts(8.0));
    let season = season(&facts, BOTH, Kind::Hitter).unwrap();
    let all = |s: &SeasonLine, key: &str| s.line[key] * s.games;
    assert!((season.games / whole.games - 1.0).abs() < 0.05, "{} of {}", season.games, whole.games);
    assert!((all(&season, "hr") / all(&whole, "hr") - 1.0).abs() < 0.05);
}

#[test]
fn nobody_plays_more_games_than_his_team() {
    let mut facts = facts();
    let him = id(1, REGULAR);
    facts.projections.iter_mut().find(|p| p.player_id == him).unwrap().line = line(bat(50.0));
    let season = season(&facts, him, Kind::Hitter).unwrap();
    // what he does in them is still all ESPN has him do
    assert!(season.games <= 40.0 && season.line["hr"] * season.games > 6.3, "{season:?}");
}

#[test]
fn a_team_with_no_game_left_leaves_its_players_no_season() {
    let mut facts = facts();
    // SF has played its last one, and ESPN still says what it said before it
    facts.games.retain(|g| g.status == 3 || ![&g.home_team, &g.away_team].contains(&&"SF".to_string()));
    assert!(season(&facts, id(1, REGULAR), Kind::Hitter).is_none());
    assert!(season(&facts, id(2, REGULAR), Kind::Hitter).is_some());
}

#[test]
fn one_who_hits_and_pitches_has_a_season_of_each() {
    let facts = facts();
    let (hits, pitches) = (season(&facts, BOTH, Kind::Hitter).unwrap(), season(&facts, BOTH, Kind::Pitcher).unwrap());
    assert!((6.0..10.0).contains(&pitches.games) && pitches.line["outs"] > 14.0, "{pitches:?}");
    // a lineup that starts him to pitch has no hitter in him that day
    let every_day = season(&facts, id(1, REGULAR), Kind::Hitter).unwrap();
    assert!((every_day.games * 0.7..every_day.games * 0.9).contains(&hits.games), "{hits:?}");
}

#[test]
fn a_league_reads_it_as_it_reads_any_sport() {
    let model = std::sync::Arc::new(Model::bundled().unwrap());
    let state = State { version: 1, built_at: now().naive_utc(), built: built(&facts()), model };
    let baseball = Baseball { state: &state };
    let next = day(2026, PLAYED);
    assert_eq!((baseball.known_from(), baseball.teams()), (next, vec!["BOS", "LAD", "NYY", "SF"]));
    assert!(baseball.team_nights("nobody").is_empty());
    let scoring =
        Scoring::points(&[("hr", 4.0), ("so", -1.0), ("k", 1.0), ("outs", 1.0)].map(|(k, w)| (k.into(), w)).into());
    let pricer = baseball.pricer(&scoring);
    let hitter = pricer.player(id(1, REGULAR)).unwrap();
    // a strikeout costs a hitter and pays a pitcher
    assert!((-0.7..-0.2).contains(&hitter.per_game), "{}", hitter.per_game);
    let night = (hitter.on)(next).night().unwrap();
    assert!((night.value - hitter.per_game).abs() < 1e-9 && night.chance > 0.9);
    // a starter's day is there when a game of it may be his, and what it pays is a start's
    let starter = pricer.player(id(1, ROTATION[0])).unwrap();
    assert!((starter.on)(next).night().unwrap().value > 18.0);
    let his = |n: usize| (starter.on)(day(2026, PLAYED + n)).night().map_or(0.0, |night| night.chance);
    assert!(his(1) < 0.3 && his(2) < 0.05, "{} {}", his(1), his(2));
    // on the day he starts, the two-way player is one of each
    let both = pricer.player(BOTH).unwrap();
    let nights: Vec<_> = (0..2).map(|kind| (both.on)(day(2026, PLAYED + 4)).in_kind(kind)).collect();
    assert!(nights[0].unwrap().value < 0.0 && nights[1].unwrap().value > 18.0, "{nights:?}");
    let line = baseball.line_on(BOTH, day(2026, PLAYED + 4), 1).unwrap();
    assert!(line.line["outs"] > 14.0 && line.line.contains_key("svhd") && !line.line.contains_key("hr"));
    assert!(baseball.line_on(id(1, REGULAR), next, 1).is_none() && baseball.line_on(id(1, REGULAR), next, 9).is_none());
    // who a category's value is measured against: all but nobody here, each with his kind
    let pools = baseball.pools();
    assert_eq!(pools.iter().map(Vec::len).collect::<Vec<_>>(), vec![2 * 4 + 1, 6 * 4]);
}

#[test]
fn the_fitted_numbers_name_only_stats_there_are() {
    let c = bundled().unwrap();
    let keys: HashSet<&str> = Kind::ALL.iter().flat_map(|kind| kind.keys()).copied().collect();
    let per_game = c.per_game.iter().flat_map(|job| job.keys());
    let per_chance = c.per_chance.iter().flat_map(|kind| kind.keys());
    for key in per_game.chain(per_chance) {
        assert!(keys.contains(key.as_str()), "{key}");
    }
    assert_eq!(Standing::of(Some("SUSPENSION")), Standing::Out);
}
