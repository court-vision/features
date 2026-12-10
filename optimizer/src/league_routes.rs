//! The league routes ("Facts in Python, processing in Rust", step 2): the Team desk's and Home's
//! league math, priced by the pricing engine in process (the `fantasy` crate).
//!
//! - `POST /v1/league/projection`: a league request (`fantasy::request::LeagueRequest`) -> every
//!   roster's weeks ahead, the league's benchmarks and the season's odds
//!   (`fantasy::projection::project`).
//! - `POST /v1/league/values`: `{"league": <request>, "window": {key, first, last}}` -> every player
//!   priced over the window and the rest of the season (`fantasy::values::price_league`).
//! - `POST /v1/league/move`: `{"league": <request>, "move": {give, get, add, drop, partner,
//!   from_day}}` -> the league with and without the move (`fantasy::moves::move_test`).
//!
//! Each answer is priced from one engine state, named under `engine` (version, morning, build time,
//! the stored snapshot it sat beside), and carries `ms`. A request the backend never sends answers
//! 400; a window or move the league can't take answers 422 with its `code` (the backend's
//! `WindowError` and `MoveError` codes); without an engine state, 503, and the backend answers from
//! its own Python.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::moves::{move_test, MoveIn};
use fantasy::price::{price, EngineSource};
use fantasy::projection::project;
use fantasy::request::LeagueRequest;
use fantasy::values::{price_league, WindowIn};
use fantasy::Refused;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::server::Config;

#[derive(Deserialize)]
pub struct ValuesRequest {
    league: LeagueRequest,
    #[serde(default)]
    window: WindowIn,
}

#[derive(Deserialize)]
pub struct MoveRequest {
    league: LeagueRequest,
    #[serde(rename = "move")]
    mv: MoveIn,
}

enum Ask {
    Projection(LeagueRequest),
    Values(ValuesRequest),
    Move(MoveRequest),
}

impl Ask {
    fn event(&self) -> &'static str {
        match self {
            Ask::Projection(_) => "league_projection",
            Ask::Values(_) => "league_values",
            Ask::Move(_) => "league_move",
        }
    }

    fn league(&self) -> &LeagueRequest {
        match self {
            Ask::Projection(req) => req,
            Ask::Values(v) => &v.league,
            Ask::Move(m) => &m.league,
        }
    }

    fn answer(&self, state: &contract::State) -> Result<Value, Refused> {
        let league = self.league();
        let priced = price(league, &EngineSource { state })?;
        match self {
            Ask::Projection(_) => Ok(project(league, &priced, None)),
            Ask::Values(v) => price_league(league, &priced, &v.window),
            Ask::Move(m) => move_test(league, &priced, &m.mv),
        }
    }
}

fn error(status: StatusCode, message: &str, code: Option<&str>) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

/// The newest state the engine built, or why there is none (a 503 sends the backend to its Python).
fn current(config: &Config) -> Result<Arc<contract::State>, String> {
    let Some(engine) = config.engine.as_ref() else {
        return Err("the engine is off: no DATABASE_URL on this service".into());
    };
    engine.current().ok_or_else(|| {
        let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
        format!("the engine has no state: {why}")
    })
}

/// The answer to one ask, worked out on a CPU of its own as a solve is.
async fn respond(config: Config, ask: Ask) -> Response {
    let event = ask.event();
    let state = match current(&config) {
        Ok(s) => s,
        Err(why) => return error(StatusCode::SERVICE_UNAVAILABLE, &why, None),
    };
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None);
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let ask = Arc::new(ask);
    let job = (ask.clone(), state.clone());
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job.0.answer(&job.1)
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let league = ask.league();
    match result {
        Ok(Ok(mut body)) => {
            tracing::info!(
                event,
                ms,
                waited_ms,
                teams = league.rosters.len(),
                players = league.players().count(),
                runs = league.runs,
                state = state.version,
                as_of = %state.as_of
            );
            body["engine"] = json!({
                "version": state.version,
                "as_of": state.as_of,
                "built_at": state.built_at,
                "stored_run": state.stored_run,
            });
            body["ms"] = json!(ms);
            Json(body).into_response()
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
            let status = if refused.code == "LEAGUE_BAD_REQUEST" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            error(status, &refused.message, Some(&refused.code))
        }
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            error(StatusCode::INTERNAL_SERVER_ERROR, "the league math failed", None)
        }
    }
}

/// A body that isn't the request answers 400 `LEAGUE_BAD_REQUEST` like any other request the backend
/// never sends (axum's own rejection would be a plain-text 422, which reads as a refused move).
fn unreadable(rejection: JsonRejection) -> Response {
    error(StatusCode::BAD_REQUEST, &rejection.body_text(), Some("LEAGUE_BAD_REQUEST"))
}

pub async fn projection(State(config): State<Config>, req: Result<Json<LeagueRequest>, JsonRejection>) -> Response {
    match req {
        Ok(Json(req)) => respond(config, Ask::Projection(req)).await,
        Err(e) => unreadable(e),
    }
}

pub async fn values(State(config): State<Config>, req: Result<Json<ValuesRequest>, JsonRejection>) -> Response {
    match req {
        Ok(Json(req)) => respond(config, Ask::Values(req)).await,
        Err(e) => unreadable(e),
    }
}

pub async fn move_tested(State(config): State<Config>, req: Result<Json<MoveRequest>, JsonRejection>) -> Response {
    match req {
        Ok(Json(req)) => respond(config, Ask::Move(req)).await,
        Err(e) => unreadable(e),
    }
}
