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
//! - `POST /v1/league/trades`: `{"league": <request>, "window": {key, first, last}, "search":
//!   {protected, partner, from_day, kept, valued}}` -> the trades both teams gain from
//!   (`league_trades::find_trades`, the trade finder's search on the engine's prices).
//! - `POST /v1/league/line`: `{"league": <request>, "line": {matchups, slot_counts, rehold_after,
//!   players, free_agents}}` -> the streaming line for a window (`league_line`, then the same solves
//!   as `/v1/stream/line`), with your players' points per game as the engine prices them.
//!
//! Each answer is priced from one engine state, named under `engine` (version, morning, build time,
//! the stored snapshot it sat beside), and carries `ms`. A request the backend never sends answers
//! 400; a window or move the league can't take answers 422 with its `code` (the backend's
//! `WindowError` and `MoveError` codes); without an engine state, 503, which the backend shows as
//! an error (step 7c).

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use engine::contract;
use fantasy::moves::{move_test, MoveIn, MoveTest};
use fantasy::price::{price, EngineSource, Priced};
use fantasy::projection::{project, LeagueProjection};
use fantasy::request::LeagueRequest;
use fantasy::values::{price_league, LeagueValues, WindowIn};
use fantasy::Refused;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::answer::{Answer, EngineState, Refusal, WithEngine};
use crate::league_line::{line_request, LineIn, ShownPlayer};
use crate::league_trades::{find_trades, FoundTrades, SearchIn};
use crate::server::{solve_line, Config, WindowLines};
use crate::stream_line::{self, MatchupLine};

/// Every player in a league priced over a window.
#[derive(Deserialize, JsonSchema)]
pub struct ValuesRequest {
    league: LeagueRequest,
    #[serde(default)]
    window: WindowIn,
}

/// A move to test against a league.
#[derive(Deserialize, JsonSchema)]
pub struct MoveRequest {
    league: LeagueRequest,
    #[serde(rename = "move")]
    mv: MoveIn,
}

/// A search for the trades both sides gain from.
#[derive(Deserialize, JsonSchema)]
pub struct TradesRequest {
    league: LeagueRequest,
    #[serde(default)]
    window: WindowIn,
    #[serde(default)]
    search: SearchIn,
}

/// The streaming line over a window of a league.
#[derive(Deserialize, JsonSchema)]
pub struct LineAsk {
    league: LeagueRequest,
    line: LineIn,
}

/// The streaming line of a window's matchups.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LeagueLine {
    pub matchups: Vec<MatchupLine>,
    /// The plans it took.
    pub solves: usize,
    /// Your players, in the roster's order.
    pub players: Vec<ShownPlayer>,
}

/// A question asked of one league.
trait Ask: Send + Sync + 'static {
    fn league(&self) -> &LeagueRequest;
}

impl Ask for LeagueRequest {
    fn league(&self) -> &LeagueRequest {
        self
    }
}

impl Ask for ValuesRequest {
    fn league(&self) -> &LeagueRequest {
        &self.league
    }
}

impl Ask for MoveRequest {
    fn league(&self) -> &LeagueRequest {
        &self.league
    }
}

impl Ask for TradesRequest {
    fn league(&self) -> &LeagueRequest {
        &self.league
    }
}

const BAD: &str = "LEAGUE_BAD_REQUEST";

/// The newest state the engine built; a 503 that says why when there is none.
fn current(config: &Config) -> Result<Arc<contract::State>, Refusal> {
    let refused = |why: &str| Refusal::coded(StatusCode::SERVICE_UNAVAILABLE, why, None);
    let Some(engine) = config.engine.as_ref() else {
        return Err(refused("the engine is off: no DATABASE_URL on this service"));
    };
    engine.current().ok_or_else(|| {
        let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
        refused(&format!("the engine has no state: {why}"))
    })
}

/// The answer to one ask, worked out on a CPU of its own as a solve is.
async fn respond<Q, A, F>(config: Config, event: &'static str, ask: Q, work: F) -> Answer<WithEngine<A>>
where
    Q: Ask,
    A: Send + 'static,
    F: FnOnce(&Q, &Priced) -> Result<A, Refused> + Send + 'static,
{
    let state = current(&config)?;
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Refusal::coded(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None));
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let ask = Arc::new(ask);
    let job = (ask.clone(), state.clone());
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let priced = price(job.0.league(), &EngineSource { state: &job.1 })?;
        work(&job.0, &priced)
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let league = ask.league();
    match result {
        Ok(Ok(answer)) => {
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
            Ok(Json(WithEngine { answer, engine: EngineState::from(&*state), ms }))
        }
        Ok(Err(refused)) => Err(refusal(event, refused)),
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            Err(Refusal::coded(StatusCode::INTERNAL_SERVER_ERROR, "the league math failed", None))
        }
    }
}

/// A request the backend never sends answers 400; a window or move the league can't take, 422 with
/// its code.
fn refusal(event: &str, refused: Refused) -> Refusal {
    tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
    let status = if refused.code == BAD { StatusCode::BAD_REQUEST } else { StatusCode::UNPROCESSABLE_ENTITY };
    Refusal::coded(status, &refused.message, Some(&refused.code))
}

pub async fn projection(
    State(config): State<Config>,
    req: Result<Json<LeagueRequest>, JsonRejection>,
) -> Answer<WithEngine<LeagueProjection>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    respond(config, "league_projection", req, |league, priced| Ok(project(league, priced, None))).await
}

pub async fn values(
    State(config): State<Config>,
    req: Result<Json<ValuesRequest>, JsonRejection>,
) -> Answer<WithEngine<LeagueValues>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    respond(config, "league_values", req, |ask, priced| price_league(&ask.league, priced, &ask.window)).await
}

pub async fn move_tested(
    State(config): State<Config>,
    req: Result<Json<MoveRequest>, JsonRejection>,
) -> Answer<WithEngine<MoveTest>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    respond(config, "league_move", req, |ask, priced| move_test(&ask.league, priced, &ask.mv)).await
}

pub async fn trades(
    State(config): State<Config>,
    req: Result<Json<TradesRequest>, JsonRejection>,
) -> Answer<WithEngine<FoundTrades>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    respond(config, "league_trades", req, |ask, priced| find_trades(&ask.league, priced, &ask.window, &ask.search))
        .await
}

/// The streaming line: the league priced and the line's request built on a CPU of its own, then
/// every matchup and lane count solved side by side as `/v1/stream/line` solves them (each solve
/// takes its own CPU, so the pricing's is let go first), and none that another ask had solved.
pub async fn line(
    State(config): State<Config>,
    req: Result<Json<LineAsk>, JsonRejection>,
) -> Answer<WithEngine<LeagueLine>> {
    const EVENT: &str = "league_line";
    let Json(ask) = req.map_err(Refusal::unreadable(BAD))?;
    let ask = Arc::new(ask);
    let state = current(&config)?;
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Refusal::coded(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None));
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let job = (ask.clone(), state.clone());
    let built = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let (ask, state) = job;
        let priced = price(&ask.league, &EngineSource { state: &state })?;
        let (request, shown) = line_request(&ask.league, &priced, &ask.line)?;
        stream_line::check(&request).map_err(|e| Refused::new(BAD, e.0))?;
        Ok::<_, Refused>((request, shown))
    })
    .await;
    let (request, shown) = match built {
        Ok(Ok(built)) => built,
        Ok(Err(refused)) => return Err(refusal(EVENT, refused)),
        Err(e) => {
            tracing::error!(event = "league_line_failed", error = %e);
            return Err(Refusal::coded(StatusCode::INTERNAL_SERVER_ERROR, "the league math failed", None));
        }
    };
    let priced_ms = started.elapsed().as_secs_f64() * 1000.0;
    let WindowLines { matchups, solves, shared } =
        solve_line(&config, &request).await.map_err(|failure| failure.refusal(EVENT))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = EVENT,
        ms,
        priced_ms,
        waited_ms,
        matchups = request.matchups.len(),
        solves,
        shared,
        players = request.players.len(),
        free_agents = request.free_agents.len(),
        days = request.days.len(),
        state = state.version,
        as_of = %state.as_of
    );
    let answer = LeagueLine { matchups, solves, players: shown };
    Ok(Json(WithEngine { answer, engine: EngineState::from(&*state), ms }))
}
