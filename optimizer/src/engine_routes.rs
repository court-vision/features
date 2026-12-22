//! The pricing engine's contract, served beside the optimizers (the "Pricing engine service" plan):
//! `POST /v1/lines`, `GET /v1/players/{id}/explain`, `GET /v1/state`,
//! `GET /v1/changes?since=<version>` and `GET /v1/rows`, each answered from one state, the newest the
//! engine built; and `POST /v1/rerun`, which gofer calls with the events it routes to the
//! engine. Without a database URL the engine never runs: the reads answer 503, and a rerun answers
//! 200 with nothing done, so its events do not pile up.
//!
//! Two more are the data platform's ("Facts in Python, processing in Rust", step 6a), and each is
//! built from what the tables hold when it is asked, for the day it names, not from that state:
//!
//! - `POST /v1/morning` (`engine::morning::MorningRequest`): every player's row for a morning as
//!   `nba.player_projections` stores it, on the notes written by hand, with the analyst's under
//!   them, or both from the one read. The morning pipeline and the analyst store what it answers.
//! - `POST /v1/morning/try` (`engine::morning::TryRequest`): one player as he stands and as a note
//!   would leave him, for the projections editor's preview.
//!
//! A request they never send answers 400; with the engine off, or the tables unreadable, 503, and
//! the data platform's run fails so that the next one asks again. Neither stores anything, and
//! neither moves the state the other routes answer from.
//!
//! `POST /v1/morning/score` (`engine::scorecard::ScoreRequest`) says how a stored morning did: the
//! rows of that morning and a night's box scores, both in the request, in; how far off the rows
//! were out. It reads no table and no state, so it answers with the engine off.

use std::sync::Arc;

use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::NaiveDate;
use engine::contract::{self, LinesRequest};
use engine::morning::{self, MorningRequest, TryRequest};
use engine::scorecard::{self, ScoreRequest};
use engine::service::Engine;
use engine::snapshot::Inputs;
use serde::{Deserialize, Serialize};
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

/// A batch of events from gofer: `{"trigger": "event", "events": [{"id", "kind", "keys", "at"}]}`,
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
/// was done, 503 when the database could not be read (gofer keeps the events and asks again).
pub async fn rerun(State(config): State<Config>, body: axum::body::Bytes) -> Response {
    // gofer's clock runs send an empty body (with its JSON content type)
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

/// The reads of a morning built to order, and how long they took: 503 when the engine is off or
/// the tables can't be read.
async fn read(config: &Config, season: &str, as_of: NaiveDate, analyst: bool) -> Result<(Inputs, f64), Unanswered> {
    let engine = engine_of(config)?;
    let started = Instant::now();
    let inputs = engine.read(season, as_of, analyst).await.map_err(|why| (StatusCode::SERVICE_UNAVAILABLE, why))?;
    Ok((inputs, started.elapsed().as_secs_f64() * 1000.0))
}

/// A build worked out on a CPU of its own, as a solve is, and how long it took.
async fn built<T, F>(config: &Config, work: F) -> Result<(T, f64), Unanswered>
where
    T: Send + 'static,
    F: FnOnce(&Engine) -> T + Send + 'static,
{
    let engine = engine_of(config)?.clone();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "shutting down".to_string()));
    };
    let started = Instant::now();
    let answer = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work(&engine)
    })
    .await
    .map_err(|e| {
        tracing::error!(event = "engine_build_failed", error = %e);
        (StatusCode::INTERNAL_SERVER_ERROR, "the build failed".to_string())
    })?;
    Ok((answer, started.elapsed().as_secs_f64() * 1000.0))
}

/// An answer with how long its read and its build took.
fn timed<T: Serialize>(answer: &T, read_ms: f64, build_ms: f64) -> Response {
    let mut body = serde_json::to_value(answer).expect("an answer serializes");
    body["read_ms"] = json!(read_ms);
    body["build_ms"] = json!(build_ms);
    Json(body).into_response()
}

/// A morning built to order: every player's row for the day named, on the notes asked for.
pub async fn morning(State(config): State<Config>, req: Result<Json<MorningRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    if let Err(refused) = req.check() {
        return error(StatusCode::BAD_REQUEST, &refused.0);
    }
    let (inputs, read_ms) = match read(&config, &req.season, req.as_of, req.reads_analyst()).await {
        Ok(done) => done,
        Err(u) => return unanswered(u),
    };
    let (kinds, reading) = (req.notes.clone(), req.reading);
    let work = move |engine: &Engine| morning::morning(&inputs, &engine.coefficients, &kinds, reading);
    let (answer, build_ms) = match built(&config, work).await {
        Ok(done) => done,
        Err(u) => return unanswered(u),
    };
    // every build of a morning prices the same players
    let rows = answer.builds.hand.as_ref().or(answer.builds.analyst.as_ref()).map_or(0, |b| b.rows.len());
    tracing::info!(
        event = "engine_morning",
        season = %answer.season,
        as_of = %answer.as_of,
        notes = ?req.notes,
        reading = req.reading,
        players = rows,
        projected = answer.read.projected,
        lines = answer.read.lines,
        newest_line = ?answer.read.newest_line,
        status_table = ?answer.read.status_table,
        read_ms,
        build_ms,
    );
    timed(&answer, read_ms, build_ms)
}

/// One player as he stands and as a note would leave him: both sides null when the model does not
/// project him, which is an answer, not a failure.
pub async fn morning_try(State(config): State<Config>, req: Result<Json<TryRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    if let Err(refused) = req.check() {
        return error(StatusCode::BAD_REQUEST, &refused.0);
    }
    let (inputs, read_ms) = match read(&config, &req.season, req.as_of, req.analyst_notes).await {
        Ok(done) => done,
        Err(u) => return unanswered(u),
    };
    let (player_id, note) = (req.player_id, req.note.clone());
    let work = move |engine: &Engine| morning::tried(&inputs, &engine.coefficients, player_id, note.as_ref());
    let (answer, build_ms) = match built(&config, work).await {
        Ok(done) => done,
        Err(u) => return unanswered(u),
    };
    tracing::info!(
        event = "engine_note_tried",
        as_of = %answer.as_of,
        player = player_id,
        note = req.note.is_some(),
        analyst_notes = req.analyst_notes,
        projected = answer.before.is_some(),
        read_ms,
        build_ms,
    );
    timed(&answer, read_ms, build_ms)
}

/// A stored morning's rows against one night's box scores: how far off they were. Sums over a few
/// hundred players, so it runs on the request's own thread with no permit.
pub async fn morning_score(req: Result<Json<ScoreRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    let started = Instant::now();
    let answer = match scorecard::score(&req) {
        Ok(answer) => answer,
        Err(refused) => return error(StatusCode::BAD_REQUEST, &refused.reason),
    };
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_morning_scored",
        as_of = %answer.as_of,
        game_date = %answer.game_date,
        players = answer.players,
        played = answer.played,
        ms,
    );
    Json(answer).into_response()
}
