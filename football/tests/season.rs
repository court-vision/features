//! A small made-up league from its facts to prices: four teams, last season and four weeks of this one, and
//! the fifth week to come with the sixth after it.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use football::chance::Standing;
use football::coefficients::bundled;
use football::facts::{Facts, Game, Player, PlayerWeek, WeekReport};
use football::service::{Model, State};
use football::state::{build, Built};
use football::stats::{Position, Stored, KEYS, PASS_YDS, REC, RUSH_ATT, TARGETS};
use football::Football;
use serde_json::json;
use sport::{Scoring, Source};

const TEAMS: [&str; 4] = ["SF", "KC", "BUF", "DET"];
const NOW: &str = "2026-10-06T15:00:00Z";

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn line(of: serde_json::Value) -> Stored {
    serde_json::from_value(of).unwrap()
}

/// The opener is on Thursday Sep 10, 2026; each team's id is its place times a hundred.
fn kickoff(season: i16, week: i16) -> DateTime<Utc> {
    at(if season == 2026 { "2026-09-13T17:00:00Z" } else { "2025-09-07T17:00:00Z" })
        + Duration::weeks(i64::from(week) - 1)
}

fn game(season: i16, week: i16, home: usize, away: usize, played: bool) -> Game {
    Game {
        id: i64::from(season) * 1000 + i64::from(week) * 10 + home as i64,
        season,
        week,
        kickoff_at: kickoff(season, week),
        home_team: TEAMS[home].into(),
        away_team: TEAMS[away].into(),
        home_score: played.then_some(24),
        away_score: played.then_some(20),
        status: if played { 3 } else { 1 },
        spread: Some(3.0),
        total: Some(44.0),
        roof: Some("outdoors".into()),
    }
}

/// Everybody on a team, first string then second: (his number, position, his line, his snaps).
fn squad() -> Vec<(i64, Position, Stored, f64)> {
    let rb = |n: f64| json!({"rush_att": n, "rush_yds": 4.3 * n, "rush_td": n / 40.0, "targets": n / 4.0, "rec": n / 5.0, "rec_yds": 1.5 * n});
    let wr = |n: f64| json!({"targets": n, "rec": 0.65 * n, "rec_yds": 8.0 * n, "rec_td": 0.05 * n});
    vec![
        (
            1,
            Position::Qb,
            line(
                json!({"pass_att": 34, "pass_cmp": 22, "pass_yds": 240, "pass_td": 1.6, "pass_int": 0.7, "rush_att": 4, "rush_yds": 18}),
            ),
            1.0,
        ),
        (3, Position::Rb, line(rb(17.0)), 0.65),
        (4, Position::Rb, line(rb(7.0)), 0.3),
        (5, Position::Wr, line(wr(10.0)), 0.9),
        (6, Position::Wr, line(wr(7.0)), 0.8),
        (7, Position::Te, line(wr(6.0)), 0.75),
        (8, Position::K, line(json!({"fg_0_39": 1, "fg_40_49": 0.5, "pat": 2.4})), 0.0),
    ]
}

fn id(team: usize, number: i64) -> i64 {
    (team as i64 + 1) * 100 + number
}

fn defense_id(team: usize) -> i64 {
    -16000 - team as i64 - 1
}

fn facts() -> Facts {
    let mut facts = Facts::default();
    // who meets whom, by turns
    let rounds = [[(0, 1), (2, 3)], [(2, 0), (3, 1)], [(0, 3), (1, 2)]];
    let weeks = (1..=17).map(|w| (2025, w)).chain((1..=6).map(|w| (2026, w)));
    for (season, week) in weeks {
        let played = season == 2025 || week <= 4;
        for (home, away) in rounds[week as usize % 3] {
            facts.games.push(game(season, week, home, away, played));
            for (team, opponent) in [(home, away), (away, home)].into_iter().filter(|_| played) {
                let did = |player_id, position: Position, line, snaps| PlayerWeek {
                    player_id,
                    season,
                    week,
                    team: TEAMS[team].into(),
                    opponent: TEAMS[opponent].into(),
                    position: position.name().into(),
                    line,
                    snap_share: Some(snaps),
                    is_final: true,
                };
                for (number, position, line, snaps) in squad() {
                    facts.player_weeks.push(did(id(team, number), position, line, snaps));
                }
                let defense = json!({"def_sack": 2, "def_int": 1, "pts_allowed": 20, "yds_allowed": 320});
                facts.player_weeks.push(did(defense_id(team), Position::Dst, line(defense), 0.0));
            }
        }
    }
    for (team, code) in TEAMS.iter().enumerate() {
        let backup = (2, Position::Qb, Stored::default(), 0.0);
        for (number, position, ..) in squad().into_iter().chain([backup]) {
            facts.players.push(Player {
                id: id(team, number),
                name: format!("{code} {number}"),
                position: position.name().into(),
                team: Some(code.to_string()),
                birth_date: Some(day("1999-05-01")),
                rookie_season: Some(2021),
                draft_pick: Some(40),
                injury_status: Some("ACTIVE".into()),
            });
            facts.week_reports.push(WeekReport {
                player_id: id(team, number),
                season: 2026,
                week: 5,
                team: code.to_string(),
                position: position.name().into(),
                roster_status: Some("ACT".into()),
                depth_rank: Some(if [2, 4, 6].contains(&number) { 2 } else { 1 }),
                ..WeekReport::default()
            });
        }
        facts.players.push(Player {
            id: defense_id(team),
            name: format!("{code} D/ST"),
            position: "D/ST".into(),
            team: Some(code.to_string()),
            birth_date: None,
            rookie_season: None,
            draft_pick: None,
            injury_status: None,
        });
    }
    facts
}

fn built(facts: &Facts) -> Built {
    build(facts, at(NOW), &bundled().unwrap()).expect("there is a season")
}

fn change(facts: &mut Facts, player: i64, to: impl Fn(&mut WeekReport)) {
    facts.week_reports.iter_mut().filter(|r| r.player_id == player).for_each(to);
}

#[test]
fn a_week_is_one_lineup_day_and_a_played_one_is_gone() {
    let mut facts = facts();
    let state = built(&facts);
    assert_eq!(state.as_of, day("2026-10-06"));
    assert_eq!(state.nights["SF"], vec![day("2026-10-06"), day("2026-10-13")]);
    assert_eq!(state.nights.len(), 4);
    let back = &state.players[&id(0, 3)];
    assert_eq!(back.weeks.iter().map(|w| w.day).collect::<Vec<_>>(), state.nights["SF"]);
    // one of the week's two games is over: its teams have only the next one left, and the week is still on
    let over = facts.games.iter_mut().find(|g| g.season == 2026 && g.week == 5).unwrap();
    (over.status, over.home_score, over.away_score) = (3, Some(10), Some(7));
    let done = over.home_team.clone();
    let state = built(&facts);
    assert_eq!(state.nights[&done], vec![day("2026-10-13")]);
    assert_eq!(state.as_of, day("2026-10-06"));
    // its stats come in the morning after: until then nothing it says is taken for a game of nothing
    let quarterback = |state: &Built| {
        let team = TEAMS.iter().position(|t| *t == done).unwrap();
        state.players[&id(team, 1)].weeks.last().unwrap().line[PASS_YDS]
    };
    assert!((quarterback(&state) - quarterback(&built(&self::facts()))).abs() < 5.0);
}

#[test]
fn a_season_that_is_over_has_no_nights_and_still_a_worth() {
    let mut facts = facts();
    facts.games.retain(|g| g.status == 3);
    let state = built(&facts);
    assert!(state.nights.is_empty());
    assert_eq!(state.as_of, day("2026-10-06"));
    let back = &state.players[&id(0, 3)];
    assert!(back.weeks.is_empty() && back.usual[RUSH_ATT] > 8.0, "{back:?}");
    assert!(build(&Facts::default(), at(NOW), &bundled().unwrap()).is_none());
}

#[test]
fn a_game_called_off_holds_nobody_up() {
    let mut facts = facts();
    facts.games.iter_mut().find(|g| g.season == 2026 && g.week == 3).unwrap().status = 1;
    assert_eq!(built(&facts).as_of, day("2026-10-06"));
}

#[test]
fn he_does_about_what_he_has_been_doing() {
    let state = built(&facts());
    let line = |number: i64| state.players[&id(0, number)].weeks[0].line;
    assert!((200.0..270.0).contains(&line(1)[PASS_YDS]), "{}", line(1)[PASS_YDS]);
    assert!((12.0..19.0).contains(&line(3)[RUSH_ATT]), "{}", line(3)[RUSH_ATT]);
    assert!(line(3)[RUSH_ATT] > line(4)[RUSH_ATT] + 4.0);
    assert!((7.5..11.0).contains(&line(5)[TARGETS]), "{}", line(5)[TARGETS]);
    // the one behind the starter has nearly nothing, and rarely plays
    let backup = &state.players[&id(0, 2)].weeks[0];
    assert!(backup.line[PASS_YDS] < 80.0 && backup.chance < 0.3, "{backup:?}");
    assert_eq!(state.players[&defense_id(0)].weeks[0].chance, 1.0);
}

#[test]
fn a_starter_who_is_out_leaves_his_work_to_the_others_until_he_is_back() {
    let fit = built(&facts());
    let mut facts = facts();
    change(&mut facts, id(0, 3), |r| r.report_status = Some("Out".into()));
    change(&mut facts, id(0, 1), |r| r.report_status = Some("Doubtful".into()));
    let hurt = built(&facts);
    let week = |state: &Built, number: i64, week: usize| state.players[&id(0, number)].weeks[week].clone();
    // the back: no chance this week, some the next, and more for the man behind him while he is gone
    assert_eq!(week(&hurt, 3, 0).chance, 0.0);
    assert!((0.2..0.5).contains(&week(&hurt, 3, 1).chance), "{}", week(&hurt, 3, 1).chance);
    let more = |w: usize| week(&hurt, 4, w).line[RUSH_ATT] - week(&fit, 4, w).line[RUSH_ATT];
    assert!(more(0) > 1.5 && more(1) > 0.0 && more(1) < more(0), "{} {}", more(0), more(1));
    // the quarterback's place goes to the second, who then plays a starter's game
    assert!(week(&hurt, 1, 0).chance < 0.1);
    assert!(week(&hurt, 2, 0).chance > 0.9 && week(&hurt, 2, 0).line[PASS_YDS] > 150.0, "{:?}", week(&hurt, 2, 0));
    // nobody on another team is moved by it
    assert_eq!(hurt.players[&id(1, 4)], fit.players[&id(1, 4)]);
}

#[test]
fn a_word_of_the_game_just_played_is_not_of_the_next() {
    let week = |facts: &Facts, number: i64, week: usize| built(facts).players[&id(0, number)].weeks[week].clone();
    let mut facts = facts();
    change(&mut facts, id(0, 3), |r| (r.report_status, r.practice) = (Some("Out".into()), Some("none".into())));
    let before = [week(&facts, 3, 1), week(&facts, 4, 1)];
    // his team plays on Thursday without him, and the week goes on
    let game = facts.games.iter_mut().find(|g| g.season == 2026 && g.week == 5 && g.home_team == "SF").unwrap();
    (game.status, game.home_score, game.away_score) = (3, Some(24), Some(20));
    let after = [week(&facts, 3, 0), week(&facts, 4, 0)];
    assert_eq!(after[0].day, day("2026-10-13"));
    assert!((after[0].chance - before[0].chance).abs() < 1e-9 && after[0].chance > 0.2, "{after:?}");
    assert!((after[1].line[RUSH_ATT] - before[1].line[RUSH_ATT]).abs() < 0.5, "{before:?} {after:?}");
    // a team with the week off is spoken of just so
    let mut off = facts.clone();
    off.games.retain(|g| !(g.season == 2026 && g.week == 5 && g.home_team == "SF"));
    assert!((week(&off, 3, 0).chance - before[0].chance).abs() < 1e-9);
    // one who did play it has nothing said of him, until ESPN says something new
    change(&mut facts, id(0, 3), |r| r.report_status = Some("Questionable".into()));
    let last: Vec<PlayerWeek> =
        facts.player_weeks.iter().filter(|w| (w.season, w.week) == (2026, 2)).cloned().collect();
    facts.player_weeks.extend(last.into_iter().map(|w| PlayerWeek { week: 5, ..w }));
    assert!(week(&facts, 3, 0).chance > 0.95, "{:?}", week(&facts, 3, 0));
    facts.players.iter_mut().find(|p| p.id == id(0, 3)).unwrap().injury_status = Some("OUT".into());
    assert_eq!(week(&facts, 3, 0).chance, 0.0);
}

#[test]
fn an_old_projection_starts_nobody_who_is_out() {
    let mut facts = facts();
    change(&mut facts, id(0, 1), |r| {
        r.espn_line = Some(line(json!({"pass_att": 34, "pass_yds": 250})));
        r.report_status = Some("Out".into());
    });
    let second = |facts: &Facts| built(facts).players[&id(0, 2)].weeks[0].clone();
    assert!(second(&facts).chance > 0.9 && second(&facts).line[PASS_YDS] > 150.0, "{:?}", second(&facts));
    // of one who may not play but still could, ESPN's word is as good as any
    change(&mut facts, id(0, 1), |r| {
        (r.report_status, r.practice) = (Some("Questionable".into()), Some("none".into()))
    });
    assert!(second(&facts).chance < 0.3, "{:?}", second(&facts));
}

#[test]
fn the_one_espn_projects_starts_before_the_one_named() {
    let mut facts = facts();
    change(&mut facts, id(0, 1), |r| r.starter = Some(true));
    let week = |facts: &Facts, number: i64| built(facts).players[&id(0, number)].weeks[0].clone();
    assert!(week(&facts, 1).chance > 0.95 && week(&facts, 2).chance < 0.3);
    // ESPN hears of a change before the file that names them does
    change(&mut facts, id(0, 2), |r| r.espn_line = Some(line(json!({"pass_att": 30, "pass_yds": 210}))));
    assert!(week(&facts, 1).chance < 0.3 && week(&facts, 2).chance > 0.95);
}

#[test]
fn what_was_said_of_him_on_another_team_is_of_another_job() {
    let mut facts = facts();
    let backup = |facts: &Facts| built(facts).players[&id(0, 2)].weeks[0].clone();
    change(&mut facts, id(0, 2), |r| r.team = TEAMS[1].into());
    let nothing_said = backup(&facts);
    // projected, and named, to start for the team he has just left
    change(&mut facts, id(0, 2), |r| {
        (r.starter, r.espn_line) = (Some(true), Some(line(json!({"pass_att": 36, "pass_yds": 280}))));
    });
    assert_eq!(backup(&facts), nothing_said);
}

#[test]
fn a_starter_who_stands_in_is_not_sure_of_the_weeks_after() {
    let mut facts = facts();
    let backup = |facts: &Facts| built(facts).players[&id(0, 2)].weeks.iter().map(|w| w.chance).collect::<Vec<_>>();
    // he has played none of the four games so far, and starts this week and the next
    change(&mut facts, id(0, 1), |r| r.roster_status = Some("RES".into()));
    let chances = backup(&facts);
    assert!(chances[0] > 0.95 && (0.7..0.85).contains(&chances[1]), "{chances:?}");
}

#[test]
fn a_practice_squad_plays_when_it_is_called_up() {
    let mut facts = facts();
    let chances = |facts: &Facts| built(facts).players[&id(0, 6)].weeks.iter().map(|w| w.chance).collect::<Vec<_>>();
    change(&mut facts, id(0, 6), |r| r.roster_status = Some("DEV".into()));
    let squad = chances(&facts);
    assert!(squad.iter().all(|chance| (0.01..0.12).contains(chance)), "{squad:?}");
    // an empty line is ESPN expecting nothing of him
    change(&mut facts, id(0, 6), |r| r.espn_line = Some(Stored::default()));
    assert_eq!(chances(&facts), squad);
    change(&mut facts, id(0, 6), |r| r.espn_line = Some(line(json!({"targets": 5, "rec": 3, "rec_yds": 40}))));
    let called = chances(&facts);
    assert!(called[0] > 0.75 && (0.4..called[0]).contains(&called[1]), "{called:?}");
}

#[test]
fn questionable_goes_by_how_he_practiced_and_espns_word_of_today_counts() {
    let mut facts = facts();
    let mut chance = |practice: &str| {
        change(&mut facts, id(0, 5), |r| {
            (r.report_status, r.practice) = (Some("Questionable".into()), Some(practice.into()));
        });
        built(&facts).players[&id(0, 5)].weeks[0].chance
    };
    let [full, limited, none] = ["full", "limited", "none"].map(&mut chance);
    assert!(full > limited && limited > none && none > 0.2, "{full} {limited} {none}");
    facts.players.iter_mut().find(|p| p.id == id(0, 5)).unwrap().injury_status = Some("OUT".into());
    assert_eq!(built(&facts).players[&id(0, 5)].weeks[0].chance, 0.0);
}

#[test]
fn espns_projection_moves_a_line_part_of_the_way() {
    let before = built(&facts()).players[&id(0, 5)].weeks[0].line;
    let mut facts = facts();
    change(&mut facts, id(0, 5), |r| r.espn_line = Some(line(json!({"targets": 16, "rec": 11, "rec_yds": 150}))));
    let after = built(&facts).players[&id(0, 5)].weeks[0].line;
    assert!(after[REC] > before[REC] + 1.0 && after[REC] < 11.0, "{} {}", before[REC], after[REC]);
    // an empty one says nothing of what he does if he plays
    change(&mut facts, id(0, 5), |r| r.espn_line = Some(Stored::default()));
    assert_eq!(built(&facts).players[&id(0, 5)].weeks[0].line, before);
}

#[test]
fn a_league_reads_it_as_it_reads_any_sport() {
    let model = std::sync::Arc::new(Model::bundled().unwrap());
    let state = State { version: 1, built_at: at(NOW).naive_utc(), built: built(&facts()), model };
    let football = Football { state: &state };
    assert_eq!(football.known_from(), day("2026-10-06"));
    assert_eq!(football.teams(), vec!["BUF", "DET", "KC", "SF"]);
    assert!(football.team_nights("nobody").is_empty() && football.pools().is_empty());
    let scoring = |rec: f64, te: f64| Scoring {
        weights: [("rec".to_string(), rec), ("rec_yds".to_string(), 0.1), ("rush_yds".to_string(), 0.1)].into(),
        position_weights: [("TE".to_string(), [("rec".to_string(), te)].into())].into(),
        offsets: Vec::new(),
    };
    let value = |scoring: &Scoring, player: i64| {
        let pricer = football.pricer(scoring);
        let his = pricer.player(player).unwrap();
        let nights: Vec<f64> =
            football.team_nights("SF").iter().map(|day| (his.on)(*day).night().unwrap().value).collect();
        assert!((nights.iter().sum::<f64>() / nights.len() as f64 - his.per_game).abs() < 1e-9);
        assert_eq!((his.on)(day("2026-10-20")).night(), None);
        his.per_game
    };
    let (plain, ppr, premium) = (scoring(0.0, 0.0), scoring(1.0, 1.0), scoring(1.0, 1.5));
    assert!(value(&ppr, id(0, 5)) > value(&plain, id(0, 5)) + 4.0);
    assert!(value(&premium, id(0, 7)) > value(&ppr, id(0, 7)) + 1.0);
    assert_eq!(value(&premium, id(0, 5)), value(&ppr, id(0, 5)));
    assert!(football.pricer(&ppr).player(999_999).is_none());
    let line = football.line_on(id(0, 3), day("2026-10-06"), 0).unwrap();
    assert!(line.line["rush_att"] > 10.0 && line.line["rush_100"] > 0.0 && line.chance > 0.9);
    assert!(football.line_on(id(0, 3), day("2026-10-07"), 0).is_none());
}

#[test]
fn the_fitted_numbers_name_only_stats_there_are() {
    let c = bundled().unwrap();
    let names: BTreeMap<&str, ()> = football::worth::stats().into_iter().map(|key| (key, ())).collect();
    let lines = c.kicking.lines.keys().chain(c.defending.lines.keys()).chain(c.long_games.keys());
    for key in c.roles.values().flat_map(|r| r.yields.keys()).chain(lines) {
        assert!(names.contains_key(key.as_str()), "{key}");
    }
    assert_eq!(c.roles.len(), Position::OFFENSE.len());
    assert!(c.chances.unsaid.len() == 6 && c.chances.ahead.len() == Standing::ALL.len() + 1);
    assert_eq!(KEYS.len(), football::stats::N);
}
