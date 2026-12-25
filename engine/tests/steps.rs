//! The steps behind a night's lines, on a small hand-made season: two teams, thirty nights played, ten ahead.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use indexmap::IndexMap;
use serde_json::Value;

use engine::contract::{Game, State};
use engine::experiments::bundled_ideas;
use engine::load::Weights;
use engine::model::{Availability, BoxLine, Prior};
use engine::notes::Note;
use engine::snapshot::{build_reading, Inputs};
use engine::steps::{climbs, Climb, Step, STEPS};

const PLAYED: i64 = 30;
const WEMBY: i64 = 1641705;

fn day(n: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 20).unwrap() + Duration::days(n)
}

fn schedule() -> Vec<Game> {
    (0..PLAYED + 10)
        .map(|n| {
            if n % 2 == 0 {
                (day(2 * n), "SAS".into(), "OKC".into())
            } else {
                (day(2 * n), "OKC".into(), "SAS".into())
            }
        })
        .collect()
}

/// Five to a team who each play every night, the first of them more of late.
fn inputs() -> Inputs {
    let (as_of, games) = (day(2 * PLAYED), schedule());
    let mut lines = Vec::new();
    for (n, (on, _, _)) in games.iter().take(PLAYED as usize).enumerate() {
        for (team, first) in [("SAS", WEMBY), ("OKC", 100)] {
            for i in 0..5 {
                let late = if i == 0 && n as i64 >= PLAYED - 4 { 6.0 } else { 0.0 };
                let minutes = 30.0 - 3.0 * i as f64 + late + (n % 3) as f64;
                // pts, reb, ast, stl, blk, tov, fgm, fga, fg3m, fg3a, ftm, fta
                let a_minute = [0.7, 0.3, 0.1, 0.03, 0.08, 0.08, 0.25, 0.5, 0.05, 0.15, 0.15, 0.2];
                lines.push(BoxLine {
                    player_id: first + i,
                    team: team.into(),
                    game_id: format!("00226{n:05}"),
                    game_date: *on,
                    minutes,
                    stats: a_minute.map(|v| v * minutes),
                });
            }
        }
    }
    let ahead: Vec<NaiveDate> = games.iter().map(|g| g.0).filter(|on| *on >= as_of).collect();
    let prior = Prior {
        minutes: 24.0,
        games: Some(70.0),
        per_game: [20.0, 8.0, 3.0, 1.0, 2.0, 3.0, 8.0, 15.0, 1.5, 4.0, 4.0, 5.0],
    };
    Inputs {
        season: "2026-27".into(),
        as_of,
        lines,
        finished: HashSet::new(),
        ahead: ["SAS", "OKC"].map(|team| (team.to_string(), ahead.clone())).into(),
        games,
        priors: HashMap::from([(WEMBY, prior)]),
        prior_source: Some("cv".into()),
        teams: IndexMap::new(),
        ages: HashMap::from([(WEMBY, 21.9)]),
        positions: (0..5).map(|i| (WEMBY + i, "C".to_string())).collect(),
        known: HashMap::new(),
        notes: HashMap::new(),
        analyst_notes: None,
        last_played: HashMap::new(),
        statuses: HashMap::new(),
        status_table: None,
        words: HashMap::new(),
    }
}

fn on(inputs: &Inputs) -> HashMap<i64, Climb> {
    let own = Weights::bundled().unwrap();
    climbs(inputs, &own.doc, &bundled_ideas().unwrap(), false, inputs.as_of).unwrap()
}

/// What a step moves his minutes by.
fn minutes(climb: &Climb, step: Step) -> f64 {
    let at = STEPS.iter().position(|s| *s == step).unwrap();
    climb[at].0 - if at == 0 { 0.0 } else { climb[at - 1].0 }
}

fn note(player_id: i64, minutes: f64, as_of: NaiveDate) -> Note {
    Note {
        id: 1,
        player_id,
        kind: "minutes".into(),
        written: as_of.and_hms_opt(6, 0, 0).unwrap(),
        review_date: as_of + Duration::days(20),
        minutes: Some(minutes),
        usage: None,
        games: None,
        return_date: None,
        until_date: None,
        depends_on: None,
    }
}

#[test]
fn the_last_step_is_the_line_every_reader_is_told() {
    let own = Weights::bundled().unwrap();
    let mut inputs = inputs();
    inputs.known.insert(WEMBY + 1, Availability { out_next: true, ..Default::default() });
    inputs.notes.insert(WEMBY + 2, note(WEMBY + 2, 12.0, inputs.as_of));
    let built = build_reading(&inputs, &own.read, false);
    let state = State::new(1, inputs.as_of.and_hms_opt(8, 0, 0).unwrap(), &inputs, built, &own.read, &inputs.games);
    for ahead in [0, 2, 14] {
        let night = inputs.as_of + Duration::days(ahead);
        let found = climbs(&inputs, &own.doc, &bundled_ideas().unwrap(), false, night).unwrap();
        assert_eq!(found.len(), 10);
        for (player, climb) in found {
            let told = state.priced_on(player, night).unwrap();
            assert_eq!(climb.len(), STEPS.len());
            assert_eq!(climb.last(), Some(&(told.minutes, told.line)), "{player}, {ahead} days ahead");
        }
    }
}

#[test]
fn what_a_night_has_shows_in_the_step_it_belongs_to() {
    let quiet = on(&inputs());
    let wemby = &quiet[&WEMBY];
    // his season so far has him at about 32 minutes, and his last four games at 37
    assert!(minutes(wemby, Step::Recent) > 1.0, "{wemby:?}");
    // nobody is out, so his teammates are worth the last place of a stored number at most
    assert!(minutes(wemby, Step::Teammates).abs() < 0.11, "{wemby:?}");
    for step in [Step::Back, Step::Note] {
        assert!(minutes(wemby, step).abs() < 1e-9, "{step:?}: {wemby:?}");
    }
    assert_ne!(wemby[5].1, wemby[6].1, "at home, by the opponent's defense");

    // more a minute over his last few games is in the same step as more minutes, and in no other
    let mut hot = inputs();
    let since = hot.as_of - Duration::days(10);
    hot.lines.iter_mut().filter(|l| l.player_id == WEMBY && l.game_date >= since).for_each(|l| l.stats[1] *= 1.5);
    let hot = &on(&hot)[&WEMBY];
    let rebounds = |climb: &Climb, at: usize| climb[at].1[1] / climb[at].0;
    let over: Vec<f64> = (0..STEPS.len()).map(|at| rebounds(hot, at) / rebounds(wemby, at) - 1.0).collect();
    assert!(over[0] > 0.0 && over[1] > 2.0 * over[0], "his season has some of it, his form more: {over:?}");
    // up to the opponent, whose night is sized by what these games had in them
    assert!(over[1..6].iter().all(|more| (more - over[1]).abs() < 0.01), "{over:?}");

    // a teammate out is worth minutes in one step; the ones before it know nothing of him
    let mut out = inputs();
    out.known.insert(WEMBY + 1, Availability { out_next: true, ..Default::default() });
    let out = &on(&out)[&WEMBY];
    assert_eq!(out[..2], wemby[..2]);
    assert!(minutes(out, Step::Teammates) > 0.5, "{out:?}");

    // a note on his minutes too
    let mut noted = inputs();
    noted.notes.insert(WEMBY, note(WEMBY, 20.0, noted.as_of));
    let noted = &on(&noted)[&WEMBY];
    assert_eq!(noted[..5], wemby[..5]);
    assert!(minutes(noted, Step::Note) < -5.0, "{noted:?}");

    // and his first game after missing five in a row
    let mut back = inputs();
    let since = back.as_of - Duration::days(10);
    back.lines.retain(|l| l.player_id != WEMBY || l.game_date < since);
    let back = &on(&back)[&WEMBY];
    assert!(minutes(back, Step::Back) < -0.5, "{back:?}");
}

#[test]
fn the_first_step_has_none_of_the_live_parts() {
    // the coefficients with every live part of a line already out come to the same first step
    let (own, ideas, inputs) = (Weights::bundled().unwrap(), bundled_ideas().unwrap(), inputs());
    let mut bare: Value = own.doc.clone();
    for idea in ideas.iter().filter(|idea| idea.step.is_some_and(|step| step != Step::Chance)) {
        for (path, value) in &idea.variants()[0] {
            engine::experiments::set(&mut bare, path, *value).unwrap();
        }
    }
    let without = climbs(&inputs, &bare, &ideas, false, inputs.as_of).unwrap();
    for (player, climb) in on(&inputs) {
        assert_eq!(climb[0], without[&player][0]);
    }
}
