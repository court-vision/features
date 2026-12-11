//! The pricing engine's contract, served beside the optimizers (the "Pricing engine service" plan):
//! `POST /v1/lines`, `GET /v1/players/{id}/explain`, `GET /v1/state`,
//! `GET /v1/changes?since=<version>` and `GET /v1/rows`, each answered from one state, the newest the
//! engine built; and `POST /v1/rerun`, which cron-runner calls with the events it routes to the
//! engine. Without a database URL the engine never runs: the reads answer 503, and a rerun answers
//! 200 with nothing done, so its events do not pile up.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract::{self, LinesRequest};
use engine::service::Engine;
use serde::Deserialize;
use serde_json::json;

use crate::server::Config;

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// Why a call can't be answered: a status and a message.
type Unanswered = (StatusCode, String);

fn unanswered((status, message): Unanswered) -> Response {
    error(status, &message)
}

/// The engine, or why there is none to answer from.
fn engine_of(config: &Config) -> Result<&Arc<Engine>, Unanswered> {
    config.engine.as_ref().ok_or_else(|| {
        (StatusCode::SERVICE_UNAVAILABLE, "the engine is off: no DATABASE_URL on this service".to_string())
    })
}

fn current(config: &Config) -> Result<Arc<contract::State>, Unanswered> {
    let engine = engine_of(config)?;
    engine.current().ok_or_else(|| {
        let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
        (StatusCode::SERVICE_UNAVAILABLE, format!("the engine has no state: {why}"))
    })
}

pub async fn lines(State(config): State<Config>, Json(req): Json<LinesRequest>) -> Response {
    let state = match current(&config) {
        Ok(s) => s,
        Err(u) => return unanswered(u),
    };
    match contract::lines(&state, &req) {
        Ok(answer) => Json(answer).into_response(),
        Err(refused) => error(StatusCode::BAD_REQUEST, &refused.reason),
    }
}

pub async fn explain(State(config): State<Config>, Path(player_id): Path<i64>) -> Response {
    let state = match current(&config) {
        Ok(s) => s,
        Err(u) => return unanswered(u),
    };
    match contract::explain(&state, player_id) {
        Some(answer) => Json(answer).into_response(),
        None => error(StatusCode::NOT_FOUND, "no projection: not on a team's roster and no preseason projection"),
    }
}

/// The state answered from, and the engine's last comparison with the stored snapshot.
pub async fn state(State(config): State<Config>) -> Response {
    let engine = match engine_of(&config) {
        Ok(e) => e,
        Err(u) => return unanswered(u),
    };
    let Some(state) = engine.current() else {
        let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
        return error(StatusCode::SERVICE_UNAVAILABLE, &format!("the engine has no state: {why}"));
    };
    Json(json!({
        "state": contract::state_info(&state),
        "shadow": engine.shadow(),
        "problem": engine.problem(),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct Since {
    since: u64,
}

pub async fn changes(State(config): State<Config>, Query(q): Query<Since>) -> Response {
    let engine = match engine_of(&config) {
        Ok(e) => e,
        Err(u) => return unanswered(u),
    };
    // `since` first: states are published in rising order, so the current one read after it is
    // never older than it, even when a new state lands between the two reads
    let from = engine.state(q.since);
    let state = match current(&config) {
        Ok(s) => s,
        Err(u) => return unanswered(u),
    };
    match from {
        Some(from) => Json(contract::changes(&from, &state)).into_response(),
        None => error(StatusCode::GONE, "that state is no longer kept: ask for the current one's lines"),
    }
}

/// Every player's row as `nba.player_projections` stores it, from the state answering, with that
/// state: what the backend prices a board from on a matched morning.
pub async fn rows(State(config): State<Config>) -> Response {
    let state = match current(&config) {
        Ok(s) => s,
        Err(u) => return unanswered(u),
    };
    Json(json!({
        "state": state.reference(),
        "rows": state.sorted_rows(),
    }))
    .into_response()
}

/// A batch of events from cron-runner: `{"trigger": "event", "events": [{"id", "kind", "keys", "at"}]}`,
/// or no body at all on a clock run (the day turning). Every kind is answered alike (a new stored
/// morning is built and compared, anything else reruns on the day as it stands), so the events are
/// only counted and named in the log.
#[derive(Deserialize)]
pub struct Rerun {
    #[serde(default)]
    trigger: Option<String>,
    #[serde(default)]
    events: Vec<serde_json::Value>,
}

/// Rebuild from what the tables hold now, and answer once the new state is published: 200 with what
/// was done, 503 when the database could not be read (cron-runner keeps the events and asks again).
pub async fn rerun(State(config): State<Config>, body: axum::body::Bytes) -> Response {
    // cron-runner's clock runs send an empty body (with its JSON content type)
    let req = if body.iter().all(u8::is_ascii_whitespace) {
        Rerun { trigger: Some("clock".into()), events: Vec::new() }
    } else {
        match serde_json::from_slice::<Rerun>(&body) {
            Ok(req) => req,
            Err(e) => return error(StatusCode::BAD_REQUEST, &format!("not a batch of events: {e}")),
        }
    };
    let mut kinds: Vec<&str> = req.events.iter().filter_map(|e| e.get("kind").and_then(|k| k.as_str())).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let Some(engine) = config.engine.as_ref() else {
        return Json(json!({"skipped": "engine off", "events": req.events.len()})).into_response();
    };
    let started = std::time::Instant::now();
    match engine.refresh().await {
        Ok(done) => {
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            tracing::info!(
                event = "engine_rerun_request",
                trigger = req.trigger.as_deref().unwrap_or(""),
                events = req.events.len(),
                kinds = ?kinds,
                refreshed = ?done,
                ms,
            );
            let state = engine.current().map(|s| s.reference());
            Json(json!({"refreshed": done, "state": state, "events": req.events.len(), "ms": ms})).into_response()
        }
        Err(why) => error(StatusCode::SERVICE_UNAVAILABLE, &why),
    }
}
