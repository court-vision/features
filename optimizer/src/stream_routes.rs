//! The streamer list and the day's swap ("Facts in Python, processing in Rust", step 4b).
//!
//! - `POST /v1/streamers/rank`: a matchup's free agents as the backend reads them (their game days
//!   in the matchup, our stored averages) and the league's points weights -> every one priced on his
//!   game days by the engine and the list in its order, what one pickup is expected to score
//!   (`fantasy::stream::answer`); with a board's `swap` part, the day's pickup and drop as well. The
//!   Week desk's market (the week's and a day's list), the daily actions' swap and Dime's streamer
//!   tool read it.
//!
//! Without an engine state every player keeps the stored average the backend sent, so the route
//! still answers, with `engine: null`. The answer carries `ms`. A request the backend never sends
//! answers 400 `STREAM_BAD_REQUEST`, and the backend ranks in Python.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::price::EngineSource;
use fantasy::stream::{answer, StreamRequest, BAD};
use serde_json::{json, Value};

use crate::board_routes::{error, to_json};
use crate::server::Config;

const EVENT: &str = "streamers_rank";

/// The engine state the values were priced from, or null.
fn engine_json(state: Option<&contract::State>) -> Value {
    match state {
        Some(s) => json!({"version": s.version, "as_of": s.as_of, "built_at": s.built_at, "stored_run": s.stored_run}),
        None => Value::Null,
    }
}

pub async fn streamers_rank(State(config): State<Config>, req: Result<Json<StreamRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let state: Option<Arc<contract::State>> = config.engine.as_ref().and_then(|e| e.current());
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
        let source = job.as_deref().map(|state| EngineSource { state });
        answer(&req, source.as_ref().map(|s| s as &dyn fantasy::price::Source)).and_then(to_json)
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok(mut body)) => {
            let projected = body["priced"].as_u64().unwrap_or(0);
            let swapped = !body["swap"].is_null();
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                players,
                projected,
                swapped,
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
            error(StatusCode::INTERNAL_SERVER_ERROR, "the streamer list failed", None)
        }
    }
}
