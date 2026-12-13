//! The day's lineup route ("Facts in Python, processing in Rust", step 4a).
//!
//! - `POST /v1/day/plan`: one team's board for a day (`fantasy::day::DayRequest`: its players as
//!   ESPN has them, our verdicts on some, the league's slots and points weights, Dime's pins and
//!   expected misses) and the plans asked of it -> the fill, IR's actions and the late-scratch
//!   reaction, ordered by the engine's prices for the day, with each player's value
//!   (`fantasy::day::answer`). The backend's Optimize today, auto-lineup and its email, the daily
//!   actions, the late-scratch pass and Dime's lineup read all ask it.
//!
//! The engine prices the players when it has a state; without one (or for a category league, which
//! sends no weights) every player keeps the value the backend sent, so the route still answers, with
//! `engine: null`. The answer carries `ms`. A request the backend never sends answers 400
//! `DAY_BAD_REQUEST`, and the backend plans in Python.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::day::{answer, DayRequest, BAD};
use fantasy::price::EngineSource;
use serde_json::{json, Value};

use crate::board_routes::{error, to_json};
use crate::server::Config;

const EVENT: &str = "day_plan";

/// The engine state the values were priced from, or null.
fn engine_json(state: Option<&contract::State>) -> Value {
    match state {
        Some(s) => json!({"version": s.version, "as_of": s.as_of, "built_at": s.built_at, "stored_run": s.stored_run}),
        None => Value::Null,
    }
}

pub async fn day_plan(State(config): State<Config>, req: Result<Json<DayRequest>, JsonRejection>) -> Response {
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
            let projected =
                body["values"].as_array().map_or(0, |v| v.iter().filter(|x| x["projected"] == json!(true)).count());
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                players,
                projected,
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
            error(StatusCode::INTERNAL_SERVER_ERROR, "the day's plan failed", None)
        }
    }
}
