//! The standard boards' routes ("Facts in Python, processing in Rust", step 3a): the data
//! platform's two valuation calls, answered by the `fantasy` crate's `boards`.
//!
//! - `POST /v1/boards/daily`: the facts of a morning (`fantasy::boards::DailyRequest`: the
//!   projection, this season's rows, each player's team, the stored live projection, the calendar)
//!   -> both standard boards, every player's place, value and games on each
//!   (`fantasy::boards::daily`). The daily_rankings pipeline stores them; the analyst's pair is the
//!   same call on its own live rows.
//! - `POST /v1/boards/standard`: the projections editor's pool (`StandardRequest`) -> each player's
//!   rank in standard points and standard 9-cat (`fantasy::boards::standard`).
//!
//! Neither reads the engine: the request carries every fact, so the routes answer with the engine
//! off too. Each answer carries `ms`. A request the data platform never sends answers 400
//! `BOARD_BAD_REQUEST`, and the data platform asks the backend instead.

use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use fantasy::boards::{daily, standard, DailyAnswer, DailyRequest, StandardAnswer, StandardRequest};
use fantasy::Refused;

use crate::answer::{Answer, Refusal, WithMs};
use crate::server::Config;

const BAD: &str = "BOARD_BAD_REQUEST";

/// One board (or ledger) question worked out on a CPU of its own, as a solve is.
pub(crate) async fn respond<A, F>(config: Config, event: &'static str, players: usize, work: F) -> Answer<WithMs<A>>
where
    A: Send + 'static,
    F: FnOnce() -> Result<A, Refused> + Send + 'static,
{
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Refusal::coded(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None));
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok(answer)) => {
            tracing::info!(event, ms, waited_ms, players);
            Ok(Json(WithMs { answer, ms }))
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
            // The caller's own question, which the backend hands back to it, and not a body it got wrong.
            let asked = refused.code == fantasy::week::BAD_ASK;
            let status = if asked { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::BAD_REQUEST };
            Err(Refusal::coded(status, &refused.message, Some(&refused.code)))
        }
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            Err(Refusal::coded(StatusCode::INTERNAL_SERVER_ERROR, &format!("{event} failed"), None))
        }
    }
}

pub async fn daily_boards(
    State(config): State<Config>,
    req: Result<Json<DailyRequest>, JsonRejection>,
) -> Answer<WithMs<DailyAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    let players = req.projections.len();
    respond(config, "boards_daily", players, move || daily(&req)).await
}

pub async fn standard_ranks(
    State(config): State<Config>,
    req: Result<Json<StandardRequest>, JsonRejection>,
) -> Answer<WithMs<StandardAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    let players = req.players.len();
    respond(config, "boards_standard", players, move || standard(&req)).await
}
