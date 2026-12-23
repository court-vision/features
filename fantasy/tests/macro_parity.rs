//! The terminal's macros (`terminal::macros`) against the web pane's own answers (`macroOf`), on random
//! weeks with random desks around them. `fixtures/macro_parity.json.gz` holds the cases
//! (`fixtures/gen_macros.ts` made them); set `MACRO_PARITY` to a plain JSON file of more to check those
//! instead.

mod answers;

use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::DeskFacts;
use fantasy::terminal::macros::{answer, MacroAnswer, MacroAsk, MacroRequest};
use fantasy::week::facts::Facts;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    pool: Vec<FreeAgent>,
    asks: Vec<Asked>,
}

#[derive(Deserialize)]
struct Asked {
    ask: MacroAsk,
    answer: Value,
}

fn cases() -> Vec<Case> {
    answers::cases("MACRO_PARITY", "macro_parity.json.gz")
}

#[test]
fn the_macros_match_the_panes() {
    answers::check(
        "weeks",
        cases().into_iter().map(|c| {
            let mut req = MacroRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: c.asks[0].ask.clone() };
            let mut out = Vec::new();
            for a in c.asks {
                let at = format!("{:?} on {:?}", a.ask.name, a.ask.day);
                req.ask = a.ask;
                let got = serde_json::to_value(answer(&req).expect("an answer")).expect("json");
                answers::diff(&at, &a.answer, &got, &mut out);
            }
            out
        }),
    );
}

fn ask(name: &str, day: Option<usize>) -> MacroAsk {
    serde_json::from_value(serde_json::json!({ "name": name, "day": day })).expect("an ask")
}

fn picks(a: &MacroAnswer) -> Vec<i64> {
    match a {
        MacroAnswer::Picks { picks, .. } => picks.iter().filter_map(|p| p.player.espn_id).collect(),
        MacroAnswer::Error { error } => panic!("an error: {error}"),
    }
}

/// The first week of the fixture where `fits` holds, as a request.
fn week_where(name: &str, fits: impl Fn(&MacroRequest) -> bool) -> MacroRequest {
    cases()
        .into_iter()
        .map(|c| MacroRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: ask(name, None) })
        .find(fits)
        .expect("a week for the test")
}

#[test]
fn a_day_the_week_doesnt_have_is_refused() {
    let mut req = week_where("out", |_| true);
    req.ask = ask("out", Some(req.week.week.days.len()));
    let refused = answer(&req).expect_err("refused");
    assert_eq!(refused.code, fantasy::week::BAD_ASK);
}

#[test]
fn a_macro_the_terminal_doesnt_have_is_not_an_ask() {
    let bad = serde_json::from_value::<MacroAsk>(serde_json::json!({ "name": "best" }));
    assert!(bad.is_err());
}

#[test]
fn fa_weighs_only_the_first_forty_of_the_search() {
    let mut req =
        week_where("fa", |r| matches!(answer(r), Ok(MacroAnswer::Picks { ref picks, .. }) if !picks.is_empty()));
    let best = req.pool.iter().max_by_key(|f| f.game_days.len()).expect("a free agent").clone();
    let filler = FreeAgent { player_id: 1, game_days: vec![], live_values: None, ..best.clone() };
    let mut pool: Vec<FreeAgent> = (0..40).map(|i| FreeAgent { player_id: 10 + i, ..filler.clone() }).collect();
    pool.push(FreeAgent { player_id: 99, ..best });
    req.pool = pool;
    req.ask = ask("fa", None);
    assert!(!picks(&answer(&req).expect("an answer")).contains(&99), "the 41st is never weighed");
    req.pool.swap(0, 40);
    assert_eq!(picks(&answer(&req).expect("an answer"))[0], 99, "the same player inside the 40 leads");
}

#[test]
fn worst_never_names_a_protected_player() {
    let mut req = week_where("worst", |r| matches!(answer(r), Ok(MacroAnswer::Picks { .. })));
    let first = picks(&answer(&req).expect("an answer"))[0];
    req.desk.protected.insert(first);
    match answer(&req).expect("an answer") {
        MacroAnswer::Picks { picks, .. } => assert_ne!(picks[0].player.espn_id, Some(first)),
        MacroAnswer::Error { error } => assert_eq!(error, "nobody on your roster can be dropped now"),
    }
}

#[test]
fn an_opponent_past_any_roster_is_refused() {
    let mut req = week_where("opp", |r| matches!(answer(r), Ok(MacroAnswer::Picks { .. })));
    let long = "W".repeat(fantasy::terminal::macros::MAX_TEAM_NAME + 1);
    // Every place the facts name the opponent.
    fn rename(v: &mut Value, to: &str) {
        match v {
            Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    match (k.as_str(), &mut *x) {
                        ("opponent_team_name", Value::String(_)) => *x = Value::String(to.into()),
                        ("opponent_team", Value::Object(t)) if t.contains_key("team_name") => {
                            t.insert("team_name".into(), Value::String(to.into()));
                            rename(x, to);
                        }
                        _ => rename(x, to),
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| rename(x, to)),
            _ => {}
        }
    }
    let mut facts = serde_json::to_value(&req.week).expect("facts");
    rename(&mut facts, &long);
    req.week = serde_json::from_value(facts).expect("facts");
    let refused = answer(&req).expect_err("refused");
    assert_eq!(refused.code, fantasy::week::BAD);
    // At the limit, it answers.
    let mut facts = serde_json::to_value(&req.week).expect("facts");
    rename(&mut facts, &long[1..]);
    req.week = serde_json::from_value(facts).expect("facts");
    assert!(answer(&req).is_ok());
}

#[test]
fn out_names_only_those_the_days_roster_carries() {
    // A week where @out names someone on a day ESPN's board was read for.
    let named = |r: &MacroRequest, d: usize| {
        let mut r = r.clone();
        r.ask = ask("out", Some(d));
        picks(&answer(&r).expect("an answer"))
    };
    let (mut req, day, first) = cases()
        .into_iter()
        .map(|c| MacroRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: ask("out", None) })
        .find_map(|r| {
            // A later day than the one whose board anchors the roster.
            let anchor = r.week.today_day?;
            let boards = r.week.boards.as_ref()?.len();
            (anchor + 1..boards.min(r.week.week.days.len()))
                .find_map(|d| {
                    let board = r.week.boards.as_ref()?.get(d)?.as_ref()?;
                    let first = *named(&r, d).first()?;
                    board.players.iter().any(|p| p.player_id == first).then_some((d, first))
                })
                .map(|(d, first)| (r, d, first))
        })
        .expect("a week for the test");
    // Off that day's board, he is no longer named for it.
    let board = req.week.boards.as_mut().unwrap()[day].as_mut().unwrap();
    board.players.retain(|p| p.player_id != first);
    assert!(!named(&req, day).contains(&first));
}
