//! The streamer list and the day's swap ("Facts in Python, processing in Rust", step 4b).
//!
//! - `POST /v1/streamers/rank`: a matchup's free agents as the backend reads them (their game days
//!   in the matchup, our stored averages) and the league's points weights -> every one priced on his
//!   game days by the engine and the list in its order, what one pickup is expected to score
//!   (`fantasy::stream::answer`); with a board's `swap` part, the day's pickup and drop as well. The
//!   Week desk's market (the week's and a day's list), the daily actions' swap and Dime's streamer
//!   tool read it.
//!
//! - `POST /v1/players/season`: a board's players (NBA ids) and the league's weights -> each one's
//!   rest-of-season price per game (`fantasy::stream::season_prices`), the Week grid's figure beside
//!   a roster player; with `days`, each one's expected points on each of them (`nights`), what the
//!   stream lanes and Dime's roster reads price a night at.
//!
//! Without an engine state every free agent keeps the stored average the backend sent, so the list
//! still answers, with `engine: null` (and a board's players go unpriced). The answers carry `ms`.
//! A request the backend never sends answers 400 `STREAM_BAD_REQUEST`, which the backend shows as an
//! error (it has no Python answer since step 7c).

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::price::{EngineSource, Source};
use fantasy::stream::{answer, season_prices, SeasonRequest, StreamRequest, BAD};
use fantasy::Refused;
use serde_json::{json, Value};

use crate::board_routes::{error, to_json};
use crate::server::Config;

const EVENT: &str = "streamers_rank";

/// The engine state the values were priced from, or null.
pub(crate) fn engine_json(state: Option<&contract::State>) -> Value {
    match state {
        Some(s) => json!({"version": s.version, "as_of": s.as_of, "built_at": s.built_at, "stored_run": s.stored_run}),
        None => Value::Null,
    }
}

/// One question priced on the engine's current state off the async threads: the answer with
/// `engine` and `ms`, the state's version and day, the time it took and waited for a permit; or the
/// error response (boxed: it is large).
pub(crate) struct Run {
    pub body: Value,
    pub ms: f64,
    pub waited_ms: f64,
    pub state: Option<u64>,
    pub as_of: Option<String>,
}

pub(crate) async fn run<R, F>(config: &Config, req: R, event: &str, what: &str, f: F) -> Result<Run, Box<Response>>
where
    R: Send + 'static,
    F: FnOnce(&R, Option<&dyn Source>) -> Result<Value, Refused> + Send + 'static,
{
    let state: Option<Arc<contract::State>> = config.engine.as_ref().and_then(|e| e.current());
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Box::new(error(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None)));
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let job = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let source = job.as_deref().map(|state| EngineSource { state });
        f(&req, source.as_ref().map(|s| s as &dyn Source))
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok(mut body)) => {
            body["engine"] = engine_json(state.as_deref());
            body["ms"] = json!(ms);
            Ok(Run {
                body,
                ms,
                waited_ms,
                state: state.as_ref().map(|s| s.version),
                as_of: state.as_ref().map(|s| s.as_of.to_string()),
            })
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
            Err(Box::new(error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code))))
        }
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            Err(Box::new(error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{what} failed"), None)))
        }
    }
}

pub async fn streamers_rank(State(config): State<Config>, req: Result<Json<StreamRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let players = req.players.len();
    match run(&config, req, EVENT, "the streamer list", |req, source| answer(req, source).and_then(to_json)).await {
        Ok(r) => {
            let projected = r.body["priced"].as_u64().unwrap_or(0);
            let swapped = !r.body["swap"].is_null();
            tracing::info!(
                event = EVENT,
                ms = r.ms,
                waited_ms = r.waited_ms,
                players,
                projected,
                swapped,
                state = r.state,
                as_of = r.as_of
            );
            Json(r.body).into_response()
        }
        Err(response) => *response,
    }
}

const SEASON_EVENT: &str = "players_season";

pub async fn players_season(State(config): State<Config>, req: Result<Json<SeasonRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let players = req.players.len();
    let priced = |req: &SeasonRequest, source: Option<&dyn Source>| season_prices(req, source).and_then(to_json);
    match run(&config, req, SEASON_EVENT, "the season prices", priced).await {
        Ok(r) => {
            let projected = r.body["priced"].as_u64().unwrap_or(0);
            tracing::info!(
                event = SEASON_EVENT,
                ms = r.ms,
                waited_ms = r.waited_ms,
                players,
                projected,
                state = r.state,
                as_of = r.as_of
            );
            Json(r.body).into_response()
        }
        Err(response) => *response,
    }
}
