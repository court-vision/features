//! The whole Week desk (`desk::view`, its presses, the market's answers) against the desk as the browser
//! worked it out, on random weeks with random choices on them. `fixtures/desk_parity.json.gz` holds the
//! cases (`fixtures/gen_desk.ts` made them); set `DESK_PARITY` to a plain JSON file of more to check
//! those instead.

mod answers;

use fantasy::desk::choices::{apply, Act, Choices};
use fantasy::desk::pool::{answer, PoolAsk, PoolRequest};
use fantasy::desk::state::{Desk, DeskFacts};
use fantasy::desk::view::{view, DeskRequest, Look};
use fantasy::week::facts::Facts;
use fantasy::week::grid::week_roster;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    choices: Choices,
    look: Look,
    view: Value,
    acts: Vec<Pressed>,
    asks: Vec<Asked>,
}

#[derive(Deserialize)]
struct Pressed {
    act: Act,
    choices: Value,
    changed: Value,
}

#[derive(Deserialize)]
struct Asked {
    ask: PoolAsk,
    answer: Value,
}

fn cases() -> Vec<Case> {
    answers::without_ir_moves(answers::cases("DESK_PARITY", "desk_parity.json.gz"), |c: &Case| {
        (&c.facts, &c.choices.staged)
    })
}

#[test]
fn the_desk_matches_the_browsers() {
    answers::check(
        "desks",
        cases().into_iter().map(|c| {
            let act = None;
            let joins = c.look.add.or(c.choices.add).and_then(|pick| pick.from);
            let got = view(&DeskRequest { week: c.facts, desk: c.desk, choices: c.choices, act, look: c.look }, None);
            let mut got = serde_json::to_value(got.expect("a desk")).expect("json");
            // What the browser never worked out.
            let own = got.as_object_mut().expect("a desk");
            ["changed", "firstTip"].iter().for_each(|k| drop(own.remove(*k)));
            answers::no_added_up_box_scores(&mut got);
            for day in got.pointer_mut("/matchup/days").and_then(Value::as_array_mut).into_iter().flatten() {
                for side in ["you", "opp"] {
                    day[side].as_object_mut().expect("a side").remove("expected");
                }
            }
            let own = got.as_object_mut().expect("a desk");
            // The browser put a day a lane missed in words of its own.
            for cell in
                own["lanes"].as_array_mut().into_iter().flatten().flat_map(|l| l["cells"].as_array_mut()).flatten()
            {
                if let Some(cell) = cell.as_object_mut() {
                    cell.retain(|k, _| k != "failed" && k != "detail");
                }
            }
            // It didn't say what a player on the court is heading for.
            let days = own.get_mut("matchup").and_then(|m| m.get_mut("days")).and_then(Value::as_array_mut);
            for row in days.into_iter().flatten().filter_map(|d| d["rows"].as_array_mut()).flatten() {
                for side in ["you", "opp"] {
                    row[side].as_object_mut().map(|p| p.remove("finishFpts"));
                }
            }
            // Nor had it a choice of what a scheduled pickup does with a full lineup.
            if let Some(add) = own["choices"]["add"].as_object_mut() {
                add.remove("bench");
            }
            for staged in own["tray"].as_array_mut().into_iter().flatten() {
                answers::without_the_choice(staged.get_mut("add"));
            }
            // The browser didn't say that a move made already drops him.
            for p in own["roster"].as_array_mut().into_iter().flatten() {
                if let Some(Value::String(why)) = p.get_mut("dropRefusal") {
                    let ours = " is dropped already: a move made earlier takes him off tomorrow's roster.";
                    if let Some(name) = why.strip_suffix(ours) {
                        *why = format!("{name} isn't on tomorrow's ESPN roster.");
                    }
                }
            }
            let mut want = c.view;
            for staged in want["tray"].as_array_mut().into_iter().flatten() {
                answers::goes_at_the_tip(staged.pointer_mut("/add/timing"));
            }
            let mut out = Vec::new();
            answers::diff("", &want, &got, &mut out);
            // From a scheduled pickup's day the browser drew the best lineup around him, and here the others
            // stay where they are set (`tests/scheduled_start.rs`).
            let seats = |at: &str| -> Option<usize> {
                if let Some(spot) = at.strip_prefix(".grid.lineups.seats[") {
                    return spot.split(']').next()?.parse().ok();
                }
                let (day, what) = at.strip_prefix(".matchup.days[")?.split_once(']')?;
                let yours = [".you", ".bars"].iter().any(|k| what.starts_with(k))
                    || what
                        .strip_prefix(".rows[")
                        .and_then(|r| r.split_once(']'))
                        .is_some_and(|(_, of)| [".you", ".edge"].iter().any(|k| of.starts_with(k)));
                day.parse().ok().filter(|_| yours)
            };
            out.retain(|at| !seats(at).is_some_and(|d| joins.is_some_and(|j| d >= j)));
            out
        }),
    );
}

#[test]
fn a_press_leaves_what_the_browser_left() {
    answers::check(
        "desks",
        cases().iter().map(|c| {
            let desk = Desk::new(&c.facts, &c.desk, c.choices.clone());
            let mut out = Vec::new();
            for p in &c.acts {
                let got = apply(&desk, &p.act);
                let at = format!("{:?}", p.act);
                let mut left = serde_json::to_value(got.choices).expect("json");
                if let Some(add) = left["add"].as_object_mut() {
                    add.remove("bench"); // a choice the browser didn't have
                }
                answers::diff(&at, &p.choices, &left, &mut out);
                answers::diff(&format!("{at} changed"), &p.changed, &serde_json::json!(got.changed), &mut out);
            }
            out
        }),
    );
}

#[test]
fn the_market_matches_the_browsers() {
    answers::check(
        "markets",
        cases().into_iter().map(|c| {
            let pool = c.desk.free_agents.clone();
            let mut req =
                PoolRequest { week: c.facts, desk: c.desk, choices: c.choices, pool, ask: PoolAsk::default() };
            let mut out = Vec::new();
            for a in c.asks {
                req.ask = a.ask;
                let got = serde_json::to_value(answer(&req, None).expect("an answer")).expect("json");
                answers::diff(&format!("{:?}", a.ask), &a.answer, &got, &mut out);
            }
            out
        }),
    );
}

#[test]
fn a_weeks_finish_is_its_grids() {
    for (i, c) in cases().iter().enumerate() {
        let desk = Desk::new(&c.facts, &c.desk, c.choices.clone());
        assert_eq!(desk.finish_with(&[]), desk.base().finish(), "week {i}");
        for fa in &c.desk.free_agents {
            for drop in [None, week_roster(&desk.source).first().map(|p| p.id)] {
                let coming = [desk.coming(fa, drop, None)];
                assert_eq!(desk.finish_with(&coming), desk.grid_with(&coming).finish(), "week {i}, {}", fa.name);
            }
        }
    }
}
