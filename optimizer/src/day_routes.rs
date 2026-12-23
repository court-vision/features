//! The day's lineup route ("Facts in Python, processing in Rust", step 4a).
//!
//! - `POST /v1/day/plan`: one team's board for a day (`fantasy::day::DayRequest`: its players as
//!   ESPN has them, our verdicts on some, the league's slots and points weights, Dime's pins and
//!   expected misses) and the plans asked of it -> the fill, IR's actions and the late-scratch
//!   reaction, ordered by the engine's prices for the day, with each player's value
//!   (`fantasy::day::answer`). The backend's Optimize today, auto-lineup and its email, the daily
//!   actions, the late-scratch pass and Dime's lineup read all ask it.
//!
//! The engine prices the players when it has a state (a category league at its category value);
//! without one every player keeps the value the backend sent, so the route still answers, with
//! `engine: null`. The answer carries `ms`. A request the backend never sends answers 400
//! `DAY_BAD_REQUEST`, which the backend shows as an error.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::Json;
use fantasy::day::{answer, DayAnswer, DayRequest, BAD};

use crate::answer::Refusal;
use crate::server::Config;
use crate::stream_routes::{run, MaybePriced, Run};

const EVENT: &str = "day_plan";

pub async fn day_plan(
    State(config): State<Config>,
    req: Result<Json<DayRequest>, JsonRejection>,
) -> MaybePriced<DayAnswer> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    let players = req.players.len();
    let Run { body, waited_ms } = run(&config, req, EVENT, "the day's plan", answer).await?;
    tracing::info!(
        event = EVENT,
        ms = body.ms,
        waited_ms,
        players,
        projected = body.answer.values.iter().filter(|v| v.projected).count(),
        state = body.engine.as_ref().map(|s| s.version),
        as_of = body.engine.as_ref().map(|s| s.as_of.to_string())
    );
    Ok(Json(body))
}
