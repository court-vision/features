//! The preseason projection's route ("Facts in Python, processing in Rust", step 6b).
//!
//! - `POST /v1/preseason` (`engine::preseason::PreseasonRequest`): the season ahead, three seasons of
//!   every player's totals, ESPN's line, the live adjustments resolved to numbers, who is in the
//!   league now and the fitted coefficients -> every rostered player's line at each stage (history
//!   alone, blended with ESPN's, with his adjustment applied), the figures unrounded, and the rostered
//!   players there is nothing to project from (`engine::preseason::answer`). The data platform's
//!   preseason pipeline stores the final lines under `cv`; its projections editor shows the stages,
//!   and tries an adjustment by asking again with it in place.
//!
//! It reads nothing: the request carries every fact, so it answers with the engine off too. The
//! answer carries `ms`. A request the data platform never sends answers 400
//! `PRESEASON_BAD_REQUEST`. There is no Python answer behind it: the pipeline's run fails and the
//! editor says the projection can't be worked out right now.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use engine::preseason::{answer, PreseasonRequest};
use fantasy::Refused;

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub const BAD: &str = "PRESEASON_BAD_REQUEST";

pub async fn preseason(State(config): State<Config>, req: Result<Json<PreseasonRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let players = req.roster.len();
    respond(config, "preseason", players, move || {
        answer(&req).map_err(|refused| Refused::new(BAD, refused.0)).and_then(to_json)
    })
    .await
}
