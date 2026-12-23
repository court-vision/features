//! The terminal's write plans (`terminal::plans`) against the web pane's own (`planWrite`), on random weeks
//! with random desks around them. `fixtures/plan_parity.json.gz` holds the cases (`fixtures/gen_plans.ts`
//! made them); set `PLAN_PARITY` to a plain JSON file of more to check those instead.
//!
//! The plans are the pane's, and so are their refusals but one kind: an add is refused by the Week desk's
//! own rule (`roster_rules::add_refusal`), which looks at tomorrow's roster once today's first tip has
//! passed where the pane's older copy looked at today's, and knows a drop from IR frees no spot. Where the
//! two refuse an add differently or only one of them refuses it, the refusal is one of those.

mod answers;

use fantasy::desk::choices::Choices;
use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::{Desk, DeskFacts};
use fantasy::terminal::plans::{answer, PlanAnswer, PlanAsk, PlanOp, PlanRequest, Write};
use fantasy::week::facts::Facts;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Case {
    facts: Facts,
    desk: DeskFacts,
    pool: Vec<FreeAgent>,
    asks: Vec<Asked>,
}

#[derive(Deserialize)]
struct Asked {
    ask: PlanAsk,
    answer: Value,
}

fn cases() -> Vec<Case> {
    answers::cases("PLAN_PARITY", "plan_parity.json.gz")
}

/// The add refusals only the desk's rule gives: dropping a player from IR frees no spot, and after today's
/// first tip an add joins tomorrow's roster.
fn desks_own(error: &str, after_tip: bool) -> bool {
    error.contains("from IR frees no spot")
        || after_tip
            && (error.ends_with("isn't on tomorrow's roster.") || error == "Your roster is full: pick someone to drop.")
}

#[test]
fn the_plans_match_the_panes() {
    let (mut planned, mut own) = (0, 0);
    answers::check(
        "weeks",
        cases().into_iter().map(|c| {
            let mut req = PlanRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: c.asks[0].ask.clone() };
            let after_tip = Desk::new(&req.week, &req.desk, Choices::default()).adds_from.is_some();
            let mut out = Vec::new();
            for a in c.asks {
                let at = format!("{:?} on {:?}", a.ask.op, a.ask.day);
                let add = matches!(a.ask.op, PlanOp::Add { .. });
                req.ask = a.ask;
                let got = answer(&req).expect("an answer");
                let got = match got {
                    PlanAnswer::Planned { plan, .. } => json!({ "plan": plan }),
                    PlanAnswer::Error { error } => json!({ "error": error }),
                };
                let (want_error, got_error) = (a.answer["error"].as_str(), got["error"].as_str());
                let refused_alike = want_error == got_error;
                let own_rule = |e: Option<&str>| e.is_some_and(|e| desks_own(e, after_tip));
                if add && !refused_alike && (own_rule(got_error) || own_rule(want_error)) {
                    own += 1;
                    continue;
                }
                planned += usize::from(got_error.is_none());
                answers::diff(&at, &a.answer, &got, &mut out);
            }
            out
        }),
    );
    eprintln!("{planned} planned, {own} refused by the desk's own add rule");
    assert!(planned > 0);
}

fn week_where(fits: impl Fn(&PlanRequest) -> bool) -> PlanRequest {
    cases()
        .into_iter()
        .flat_map(|c| {
            let (week, desk, pool) = (c.facts, c.desk, c.pool);
            c.asks.into_iter().map(move |a| PlanRequest {
                week: week.clone(),
                desk: desk.clone(),
                pool: pool.clone(),
                ask: a.ask,
            })
        })
        .find(fits)
        .expect("a week for the test")
}

fn planned(req: &PlanRequest) -> Option<Write> {
    match answer(req).ok()? {
        PlanAnswer::Planned { write, .. } => Some(write),
        PlanAnswer::Error { .. } => None,
    }
}

#[test]
fn a_lineup_write_names_the_days_board_and_its_moves() {
    let req = week_where(|r| matches!(planned(r), Some(Write::Lineup { .. })));
    let Some(Write::Lineup { day, scoring_period_id, roster_version, moves }) = planned(&req) else { unreachable!() };
    let board = req.week.boards.as_ref().and_then(|b| b.get(day)?.as_ref()).expect("the day's board");
    assert_eq!(
        (Some(scoring_period_id), Some(roster_version)),
        (board.scoring_period_id, board.roster_version.clone())
    );
    assert!(!moves.is_empty());
    for m in moves {
        let p = board.players.iter().find(|p| p.player_id == m.player_id).expect("a player on the board");
        assert_eq!(p.lineup_slot_id, m.from_slot_id, "a move starts where ESPN has him");
    }
}

#[test]
fn an_add_made_now_is_a_transaction_on_todays_board_and_a_later_one_a_pickup() {
    let now = week_where(|r| matches!(planned(r), Some(Write::Transact { add: Some(_), .. })));
    let today = now.week.today_day.and_then(|t| now.week.boards.as_ref()?.get(t)?.clone()).expect("today's board");
    let Some(Write::Transact { scoring_period_id, roster_version, .. }) = planned(&now) else { unreachable!() };
    assert_eq!((Some(scoring_period_id), Some(roster_version)), (today.scoring_period_id, today.roster_version));

    let later = week_where(|r| matches!(planned(r), Some(Write::Schedule { .. })));
    let Some(Write::Schedule { day, scoring_period_id, .. }) = planned(&later) else { unreachable!() };
    assert_eq!(later.ask.day, Some(day), "scheduled for the prompt's day");
    // ESPN numbers each day one on from the one before, counted from today's board (`periodMapper`).
    let boards = later.week.boards.as_deref().unwrap_or_default();
    let anchor = later.week.today_day.and_then(|t| boards.get(t)?.as_ref()).or_else(|| boards.iter().flatten().next());
    let anchor = anchor.expect("today's board");
    let date = |s: &str| s.parse::<chrono::NaiveDate>().expect("a date");
    let from = date(anchor.nba_date.as_deref().expect("its date"));
    let to = later.week.week.days.iter().find(|d| d.day_index == day as i64).expect("the day");
    let to = date(&to.date);
    assert_eq!(Some(scoring_period_id), anchor.scoring_period_id.map(|p| p + (to - from).num_days()));
}

#[test]
fn a_day_the_week_doesnt_have_is_refused() {
    let mut req = week_where(|_| true);
    req.ask.day = Some(req.week.week.days.len());
    assert_eq!(answer(&req).expect_err("refused").code, fantasy::week::BAD_ASK);
}

#[test]
fn an_op_the_terminal_doesnt_have_is_not_an_ask() {
    assert!(serde_json::from_value::<PlanOp>(json!({ "kind": "trade", "p": 1 })).is_err());
    assert!(serde_json::from_value::<PlanOp>(json!({ "kind": "swap", "a": 1 })).is_err());
}

#[test]
fn a_board_with_no_roster_version_plans_no_lineup_write() {
    let mut req = week_where(|r| matches!(planned(r), Some(Write::Lineup { .. })));
    for b in req.week.boards.iter_mut().flatten().flatten() {
        b.roster_version = None;
    }
    match answer(&req).expect("an answer") {
        PlanAnswer::Error { error } => assert_eq!(error, "ESPN hasn't opened today's lineup yet."),
        PlanAnswer::Planned { .. } => panic!("a write with no roster version"),
    }
}
