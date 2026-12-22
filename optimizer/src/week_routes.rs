//! A team's matchup week (`POST /v1/week`): the Week desk's week math on the server, for the desk,
//! the terminal and the `cv` command line.
//!
//! The backend sends the facts it read (the matchup's days, tonight's live rows, ESPN's board for
//! each day, our verdicts) and the desk's what-ifs, kept apart (`fantasy::week::WeekRequest`); the
//! answer is the week's players and games (`source`) and every day's lineup, cells and totals
//! (`grid`), with the terminal's layout (`terminal`) when it asks. No engine state is read: the
//! prices are the ones the boards carry. A request the backend never sends answers 400
//! `WEEK_BAD_REQUEST`.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use fantasy::week::{answer, WeekRequest, BAD};

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub async fn week(State(config): State<Config>, req: Result<Json<WeekRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let players = req.facts.boards.as_ref().and_then(|b| b.iter().flatten().next()).map_or(0, |b| b.players.len());
    respond(config, "week", players, move || answer(&req).and_then(to_json)).await
}
