//! The Draft lab's board ("Facts in Python, processing in Rust", step 5a).
//!
//! - `POST /v1/draft/board`: one room's facts as the backend reads them
//!   (`fantasy::draft::DraftRequest`: the league's scoring and lineup, the pool before this season's
//!   games, this season's rows, ESPN's market facts, the calendar, who is drafted and whose pick is
//!   next) -> every player valued the way the league scores, his place on the big board and in this
//!   room, the league's playoff weeks, the roster's category needs and lineup congestion, and the
//!   five pick cards with every term of the score (`fantasy::draft::board`). The backend lays the
//!   answer out in rows and sorts them.
//!
//! Before opening night the request carries every fact, so the route answers with the engine off
//! and `engine: null`. A board held in season (`first_day`) is priced from the engine's state in
//! process: its lines and each player's chance for every game left. A state that can't price the
//! day (another season's, or more than two days old) leaves the board on the blend of projection
//! and season, as a morning with no projection always did, with `engine: null`. With no state at
//! all an in-season board answers 503, and the backend answers from its own Python. The answer
//! carries `ms`. A request the backend never sends answers 400 `DRAFT_BAD_REQUEST`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::draft::{board, live_from, DraftRequest};
use serde_json::json;

use crate::board_routes::{error, to_json};
use crate::server::Config;
use crate::stream_routes::engine_json;

const EVENT: &str = "draft_board";
const BAD: &str = "DRAFT_BAD_REQUEST";

pub async fn draft_board(State(config): State<Config>, req: Result<Json<DraftRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    // only a board held in season reads the engine
    let state: Option<Arc<contract::State>> = match req.first_day {
        Some(_) => match config.engine.as_ref().and_then(|e| e.current()) {
            Some(state) => Some(state),
            None => {
                let why = match config.engine.as_ref() {
                    Some(engine) => engine.problem().unwrap_or_else(|| "no state built yet".into()),
                    None => "no DATABASE_URL on this service".into(),
                };
                let message = format!("an in-season board needs the engine's state: {why}");
                return error(StatusCode::SERVICE_UNAVAILABLE, &message, None);
            }
        },
        None => None,
    };
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None);
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let players = req.players.len();
    let job = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let live = match (job.as_deref(), req.first_day) {
            (Some(state), Some(first_day)) => live_from(state, &req.season, first_day),
            _ => None,
        };
        let answer = board(&req, live.as_ref())?;
        // the state priced it only where its rows did: a stale one left the board on the blend
        let priced = answer.in_season.as_ref().is_some_and(|s| s.live_as_of.is_some());
        to_json(answer).map(|body| (body, priced))
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok((mut body, priced))) => {
            let state = state.filter(|_| priced);
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                players,
                valued = body["players"].as_array().map_or(0, Vec::len),
                state = state.as_ref().map(|s| s.version),
                as_of = state.as_ref().map(|s| s.as_of.to_string())
            );
            body["engine"] = engine_json(state.as_deref());
            body["ms"] = json!(ms);
            Json(body).into_response()
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{EVENT}_refused"), code = %refused.code, reason = %refused.message);
            error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code))
        }
        Err(e) => {
            tracing::error!(event = format!("{EVENT}_failed"), error = %e);
            error(StatusCode::INTERNAL_SERVER_ERROR, "the draft board failed", None)
        }
    }
}
