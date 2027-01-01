//! The terminal's write plans (`terminal::plans`) against the web pane's own (`planWrite`), on random weeks
//! with random desks around them. `fixtures/plan_parity.json.gz` holds the cases (`fixtures/gen_plans.ts`
//! made them); set `PLAN_PARITY` to a plain JSON file of more to check those instead.
//!
//! The plans are the pane's, and so are their refusals but one kind: an add is refused by the Week desk's
//! own rule (`roster_rules::add_refusal`), which looks at tomorrow's roster once today's first tip has
//! passed where the pane's older copy looked at today's, and knows a drop from IR frees no spot. Where the
//! two refuse an add differently or only one of them refuses it, the refusal is one of those. And the
//! pane didn't know a player whom a move made after today's tip drops (on today's board, off tomorrow's):
//! any write that moves or drops him is refused for it here.
//!
//! What a scheduled pickup adds isn't the pane's either: the pane drew his day's best lineup around him, and
//! the lineup stays as it is set but for the spot he takes. So it is never more than the pane's.

mod answers;

use fantasy::desk::choices::Choices;
use fantasy::desk::market::FreeAgent;
use fantasy::desk::state::{Desk, DeskFacts};
use fantasy::terminal::plans::{answer, PlanAsk, PlanOp, PlanRequest, Write};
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
    let (mut planned, mut own, mut dropped, mut waits, mut scheduled) = (0, 0, 0, 0, 0);
    answers::check(
        "weeks",
        cases().into_iter().map(|c| {
            let mut req = PlanRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: c.asks[0].ask.clone() };
            let after_tip = Desk::new(&req.week, &req.desk, Choices::default()).adds_from.is_some();
            let mut out = Vec::new();
            for mut a in c.asks {
                answers::goes_at_the_tip(a.answer.pointer_mut("/plan/timing"));
                let at = format!("{:?} on {:?}", a.ask.op, a.ask.day);
                let add = matches!(a.ask.op, PlanOp::Add { .. });
                req.ask = a.ask;
                let got = answer(&req).expect("an answer");
                let mut got = match got.error {
                    None => json!({ "plan": got.plan }),
                    Some(error) => json!({ "error": error }),
                };
                let (want_error, got_error) = (a.answer["error"].as_str(), got["error"].as_str());
                let refused_alike = want_error == got_error;
                let own_rule = |e: Option<&str>| e.is_some_and(|e| desks_own(e, after_tip));
                if add && !refused_alike && (own_rule(got_error) || own_rule(want_error)) {
                    own += 1;
                    continue;
                }
                if !refused_alike && got_error.is_some_and(|e| after_tip && e.contains(" is dropped already: ")) {
                    dropped += 1;
                    continue;
                }
                // The pane didn't know when ESPN takes a move to or from IR.
                let of_ir = |m: &Value| m["from"] == "IR" || m["to"] == "IR";
                let wanted_ir = a.answer["plan"]["moves"].as_array().is_some_and(|all| all.iter().any(of_ir));
                if wanted_ir && got_error.is_some_and(|e| e.starts_with("ESPN takes ") && e.contains(" IR move for ")) {
                    waits += 1;
                    continue;
                }
                planned += usize::from(got_error.is_none());
                answers::without_the_choice(got.get_mut("plan"));
                if add && got["plan"]["scheduled"] == json!(true) {
                    scheduled += 1;
                    let gains = [&mut a.answer, &mut got].map(|v| v["plan"]["gain"].take().as_f64());
                    let [Some(best), Some(his)] = gains else { panic!("{at}: a pickup with no gain") };
                    assert!(his <= best + 1e-9, "{at}: adds {his}, more than the best lineup's {best}");
                }
                answers::diff(&at, &a.answer, &got, &mut out);
            }
            out
        }),
    );
    eprintln!("{planned} planned, {own} refused by the desk's own add rule, {dropped} for a player dropped already, {waits} for an IR move ESPN doesn't take yet, {scheduled} scheduled");
    assert!(planned > 0 && dropped > 0 && waits > 0 && scheduled > 0);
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
    answer(req).ok()?.write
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
    let got = answer(&req).expect("an answer");
    assert_eq!(got.error.as_deref(), Some("ESPN hasn't opened today's lineup yet."));
    assert_eq!((got.plan, got.write), (None, None), "a write with no roster version");
}

/// A lineup Dime proposed is planned as the same lineup any command makes: on every case, each
/// lineup a `swap`, `start` or `bench` planned, asked again as `set` with its own moves, plans the
/// same moves and prints the same plan; its moves asked onto the board they came from change nothing.
#[test]
fn a_set_of_a_plans_moves_plans_the_same_lineup() {
    let (mut same, mut nothing) = (0, 0);
    for c in cases() {
        let mut req = PlanRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: c.asks[0].ask.clone() };
        for a in c.asks {
            if !matches!(a.ask.op, PlanOp::Swap { .. } | PlanOp::Start { .. } | PlanOp::Bench { .. }) {
                continue;
            }
            req.ask = a.ask;
            let got = answer(&req).expect("an answer");
            let (Some(plan), Some(Write::Lineup { day, moves, .. })) = (got.plan, got.write) else {
                continue;
            };
            let at = format!("{:?} on {:?}", req.ask.op, req.ask.day);
            let wanted: Vec<[i64; 2]> = moves.iter().map(|m| [m.player_id, m.to_slot_id]).collect();
            let mut set = req.clone();
            set.ask.op = PlanOp::Set { moves: wanted };
            let again = answer(&set).expect("an answer");
            match (again.plan, again.write, again.error) {
                (Some(got), Some(Write::Lineup { day: d, moves: m, .. }), None) => {
                    assert_eq!((d, &m), (day, &moves), "{at}: the set's write");
                    assert_eq!(got, plan, "{at}: the set's plan");
                }
                other => panic!("{at}: the set planned {other:?}"),
            }
            same += 1;
            let back: Vec<[i64; 2]> = moves.iter().map(|m| [m.player_id, m.from_slot_id]).collect();
            set.ask.op = PlanOp::Set { moves: back };
            let shown = answer(&set).expect("an answer");
            assert!(
                shown.plan.is_none() && shown.write.is_none(),
                "{at}: a set of the board as it stands planned a write"
            );
            assert_eq!(shown.error.as_deref(), Some("ESPN already shows this lineup: nothing to change"), "{at}");
            nothing += 1;
        }
    }
    eprintln!("{same} lineups planned again as a set, {nothing} refused as already shown");
    assert!(same > 0);
}

#[test]
fn a_set_names_players_on_the_days_board_once_each() {
    let c = cases().into_iter().next().expect("a case");
    let mut req = PlanRequest { week: c.facts, desk: c.desk, pool: c.pool, ask: c.asks[0].ask.clone() };
    let refused = |req: &PlanRequest| {
        let got = answer(req).expect("an answer");
        assert!(got.plan.is_none() && got.write.is_none(), "planned {got:?}");
        got.error.expect("why")
    };
    req.ask.op = PlanOp::Set { moves: vec![] };
    assert_eq!(refused(&req), "name a move");
    req.ask.op = PlanOp::Set { moves: vec![[987_654_321, 12]] };
    assert_eq!(refused(&req), "#987654321 isn't on that day's roster");
}
