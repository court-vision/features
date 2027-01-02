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
use axum::Json;
use fantasy::desk::pool::{self, PoolAnswer, PoolRequest};
use fantasy::desk::view::{self, DeskRequest, DeskView};
use fantasy::week::facts::Facts;
use fantasy::week::{check_facts, BAD};

use crate::answer::{Answer, Refusal, WithMs};
use crate::board_routes::respond;
use crate::server::Config;
use crate::sources::Model;

pub async fn desk(
    State(config): State<Config>,
    req: Result<Json<DeskRequest>, JsonRejection>,
) -> Answer<WithMs<DeskView>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(refused) = check_facts(&req.week) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)));
    }
    let players = rostered(&req.week);
    // One drawn without it is short of a category league's stat lines, and of each player's points if he plays.
    let model = Model::newest(&config, req.week.sport()).ok();
    respond(config, "desk", players, move || {
        let source = model.as_ref().map(Model::source);
        view::view(&req, source.as_deref())
    })
    .await
}

pub async fn market(
    State(config): State<Config>,
    req: Result<Json<PoolRequest>, JsonRejection>,
) -> Answer<WithMs<PoolAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(refused) = check_facts(&req.week) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)));
    }
    let players = req.pool.len();
    // Only where players take turns does a day's worth come from it (`fantasy::week::worth`).
    let sport = req.week.sport();
    let model = sport.slots().split().then(|| Model::newest(&config, sport).ok()).flatten();
    respond(config, "desk_pool", players, move || {
        let source = model.as_ref().map(Model::source);
        pool::answer(&req, source.as_deref())
    })
    .await
}

fn rostered(week: &Facts) -> usize {
    week.boards.as_ref().and_then(|b| b.iter().flatten().next()).map_or(0, |b| b.players.len())
}
