//! The week (`fantasy::week::answer`) against the Week desk's own TypeScript (`sourceFromApi`,
//! `withVerdicts`, `buildWeekGrid`) on random weeks: every fact and what-if the desk can send.
//! `fixtures/week_parity.json.gz` holds the cases and the desk's answers; set `WEEK_PARITY` to a
//! plain JSON file of more cases to check those instead.

mod answers;

use fantasy::week::grid::{CellState, GridRow, Leave};
use fantasy::week::{answer, WeekRequest};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    request: WeekRequest,
    expected: Value,
}

#[test]
fn the_week_matches_the_desk() {
    let recorded: Vec<Case> = answers::cases("WEEK_PARITY", "week_parity.json.gz");
    let mut cases = answers::without_ir_moves(recorded, |c| (&c.request.facts, &c.request.ask.staged));
    answers::check(
        "weeks",
        cases.iter_mut().map(|case| {
            let mut got = serde_json::to_value(answer(&case.request, None).expect("answer")).expect("json");
            answers::no_added_up_box_scores(&mut got);
            let staged = !case.request.ask.staged.is_empty();
            [&mut got, &mut case.expected]
                .into_iter()
                .for_each(|answer| answers::no_finished_seats_under_staged_moves(staged, answer));
            let mut out = Vec::new();
            answers::diff("", &case.expected, &got, &mut out);
            out
        }),
    );
}

/// The desk of these cases drew no such mark, so one is laid on a player whose game is on.
#[test]
fn the_grid_marks_who_is_on_the_court() {
    let cases: Vec<Case> = answers::one("week_parity.json.gz");
    let on_court = |request: &WeekRequest| -> Vec<(Option<i64>, usize, CellState)> {
        let grid = answer(request, None).expect("answer").grid;
        let marked = |row: &GridRow| {
            let cells = row.cells.iter().enumerate().filter(|(_, cell)| cell.on_court);
            cells.map(|(day, cell)| (row.player_id, day, cell.state)).collect::<Vec<_>>()
        };
        grid.rows.iter().flat_map(marked).collect()
    };
    let (mut request, player, day) = cases
        .into_iter()
        .find_map(|Case { request, .. }| {
            let grid = answer(&request, None).expect("answer").grid;
            grid.rows.iter().find_map(|row| {
                let day = row.cells.iter().position(|cell| cell.state == CellState::Live && cell.note.is_some())?;
                Some((request.clone(), row.player_id, day))
            })
        })
        .expect("a week with a game on");
    assert_eq!(on_court(&request), []);

    let roster = &mut request.facts.live.as_mut().expect("tonight's lines").your_team.roster;
    let his = roster.iter_mut().find(|p| Some(p.player_id) == player).expect("his line");
    his.live.as_mut().expect("his box score").on_court = true;
    assert_eq!(on_court(&request), [(player, day, CellState::Live)]);

    // Staged to drop, he is on the court all the same.
    request.ask.dropping = vec![Leave { id: player.expect("a player"), from: day }];
    assert_eq!(on_court(&request), [(player, day, CellState::Live)]);
}
