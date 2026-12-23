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
use axum::Json;
use engine::contract;
use fantasy::price::{EngineSource, Source};
use fantasy::stream::{answer, season_prices, SeasonAnswer, SeasonRequest, StreamAnswer, StreamRequest, BAD};
use fantasy::Refused;

use crate::answer::{Answer, EngineState, Refusal, WithEngine};
use crate::server::Config;

const EVENT: &str = "streamers_rank";

/// One question priced on the engine's current state, and how long it waited for a CPU.
pub(crate) struct Run<A> {
    pub body: WithEngine<A, Option<EngineState>>,
    pub waited_ms: f64,
}

/// One question priced on the engine's current state (or on none) off the async threads.
pub(crate) async fn run<R, A, F>(config: &Config, req: R, event: &str, what: &str, f: F) -> Result<Run<A>, Refusal>
where
    R: Send + 'static,
    A: Send + 'static,
    F: FnOnce(&R, Option<&dyn Source>) -> Result<A, Refused> + Send + 'static,
{
    let state: Option<Arc<contract::State>> = config.engine.as_ref().and_then(|e| e.current());
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Refusal::coded(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None));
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
        Ok(Ok(answer)) => {
            let engine = state.as_deref().map(EngineState::from);
            Ok(Run { body: WithEngine { answer, engine, ms }, waited_ms })
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
            Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)))
        }
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            Err(Refusal::coded(StatusCode::INTERNAL_SERVER_ERROR, &format!("{what} failed"), None))
        }
    }
}

/// An answer priced with or without the engine: `engine` is null when it has no state.
pub(crate) type MaybePriced<A> = Answer<WithEngine<A, Option<EngineState>>>;

pub async fn streamers_rank(
    State(config): State<Config>,
    req: Result<Json<StreamRequest>, JsonRejection>,
) -> MaybePriced<StreamAnswer> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    let players = req.players.len();
    let Run { body, waited_ms } = run(&config, req, EVENT, "the streamer list", answer).await?;
    tracing::info!(
        event = EVENT,
        ms = body.ms,
        waited_ms,
        players,
        projected = body.answer.priced,
        swapped = body.answer.swap.is_some(),
        state = body.engine.as_ref().map(|s| s.version),
        as_of = body.engine.as_ref().map(|s| s.as_of.to_string())
    );
    Ok(Json(body))
}

const SEASON_EVENT: &str = "players_season";

pub async fn players_season(
    State(config): State<Config>,
    req: Result<Json<SeasonRequest>, JsonRejection>,
) -> MaybePriced<SeasonAnswer> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    let players = req.players.len();
    let Run { body, waited_ms } = run(&config, req, SEASON_EVENT, "the season prices", season_prices).await?;
    tracing::info!(
        event = SEASON_EVENT,
        ms = body.ms,
        waited_ms,
        players,
        projected = body.answer.priced,
        state = body.engine.as_ref().map(|s| s.version),
        as_of = body.engine.as_ref().map(|s| s.as_of.to_string())
    );
    Ok(Json(body))
}
