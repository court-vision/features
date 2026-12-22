//! The Week desk (`POST /v1/desk`) and its market (`POST /v1/desk/pool`), worked out here so the browser
//! only draws them.
//!
//! The backend sends the facts it read for the week (`week`, as `/v1/week` takes them) and for the desk
//! (`desk`: free agents, stream lanes, pickups, limits, today's moves) with what the browser sent: the
//! user's `choices`, the press that changed them (`act`) and what is on screen (`look`). The answer is
//! the new choices and everything the desk draws (`fantasy::desk::view`). The market is its own ask,
//! since it weighs a pool of free agents the desk itself never reads (`fantasy::desk::pool`). A request
//! that names a day the week doesn't have answers 422 `WEEK_BAD_ASK` and facts no league has 400
//! `WEEK_BAD_REQUEST`, as `/v1/week`'s do.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use fantasy::desk::pool::{self, PoolRequest};
use fantasy::desk::view::{self, DeskRequest};
use fantasy::week::facts::Facts;
use fantasy::week::{check_facts, BAD};

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub async fn desk(State(config): State<Config>, req: Result<Json<DeskRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check_facts(&req.week) {
        return error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code));
    }
    let players = rostered(&req.week);
    respond(config, "desk", players, move || view::view(&req).and_then(to_json)).await
}

pub async fn market(State(config): State<Config>, req: Result<Json<PoolRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check_facts(&req.week) {
        return error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code));
    }
    let players = req.pool.len();
    respond(config, "desk_pool", players, move || pool::answer(&req).and_then(to_json)).await
}

fn rostered(week: &Facts) -> usize {
    week.boards.as_ref().and_then(|b| b.iter().flatten().next()).map_or(0, |b| b.players.len())
}
