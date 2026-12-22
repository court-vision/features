//! A team's matchup week (`POST /v1/week`): the Week desk's week math on the server, for the desk,
//! the terminal and the `cv` command line.
//!
//! The backend sends the facts it read (the matchup's days, tonight's live rows, ESPN's board for
//! each day, our verdicts) and the desk's what-ifs, kept apart (`fantasy::week::WeekRequest`); the
//! answer is the week's players and games (`source`) and every day's lineup, cells and totals
//! (`grid`), with the terminal's layout (`terminal`) when it asks. No engine state is read: the
//! prices are the ones the boards carry. An ask that names a day the week doesn't have answers 422
//! `WEEK_BAD_ASK` (the backend hands it back to the desk as its own refusal); a request the backend
//! never sends (a body that doesn't parse, a board laying out more seats than any league), 400
//! `WEEK_BAD_REQUEST`.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use fantasy::week::{answer, check, WeekRequest, BAD};

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub async fn week(State(config): State<Config>, req: Result<Json<WeekRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check(&req) {
        tracing::warn!(event = "week_refused", code = %refused.code, reason = %refused.message);
        // The ask is the desk's (a day the week lacks); facts no league has are the backend's to fix.
        let status = if refused.code == BAD { StatusCode::BAD_REQUEST } else { StatusCode::UNPROCESSABLE_ENTITY };
        return error(status, &refused.message, Some(&refused.code));
    }
    let players = req.facts.boards.as_ref().and_then(|b| b.iter().flatten().next()).map_or(0, |b| b.players.len());
    respond(config, "week", players, move || answer(&req).and_then(to_json)).await
}
