//! The move ledger's scoring route ("Facts in Python, processing in Rust", step 3b).
//!
//! - `POST /v1/ledger/score`: one league's moves, the box scores of the players they touched and
//!   the league's scoring (`fantasy::ledger::LedgerRequest`) -> each move's three windows (the day,
//!   the rest of the matchup, two weeks), as the backend's `score_window` built them
//!   (`fantasy::ledger::score`). The data platform's move_ledger pipeline finds the moves, sends
//!   them here league by league, and stores the rows.
//!
//! Like the boards, it reads nothing: the request carries every fact, so it answers with the engine
//! off too. The answer carries `ms`. A request the data platform never sends answers 400
//! `LEDGER_BAD_REQUEST`, and that league's rebuild fails (the run retries on the next poll).

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::Json;
use fantasy::ledger::{score, LedgerAnswer, LedgerRequest};

use crate::answer::{Answer, Refusal, WithMs};
use crate::board_routes::respond;
use crate::server::Config;

pub async fn ledger_score(
    State(config): State<Config>,
    req: Result<Json<LedgerRequest>, JsonRejection>,
) -> Answer<WithMs<LedgerAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable("LEDGER_BAD_REQUEST"))?;
    let moves = req.moves.len();
    respond(config, "ledger_score", moves, move || score(&req)).await
}
