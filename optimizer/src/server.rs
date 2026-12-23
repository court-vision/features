//! The HTTP side: `/health`, `/v1/stream/plan`, `/v1/stream/line`, `/v1/trades/find`, the league
//! routes (`league_routes`, the line and trades among them), the standard boards
//! (`board_routes`), the move ledger's scoring (`ledger_routes`), the day's lineup (`day_routes`),
//! the streamer list, the day's swap and a board's season prices (`stream_routes`), the matchup's
//! what-if and win chance (`matchup_routes`), an NBA game's win chance as it ran (`game_routes`), the
//! Draft lab's board, recap and mock seats (`draft_routes`), the stats rankings' category scores
//! (`stats_routes`), the pricing engine's contract (`engine_routes`), and a 410 where the Go lineup
//! generator answered.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use engine::service::Engine;

use crate::board_routes;
use crate::day_routes;
use crate::desk_routes;
use crate::draft_routes;
use crate::engine_routes;
use crate::game_routes;
use crate::league_routes;
use crate::ledger_routes;
use crate::matchup_routes;
use crate::preseason_routes;
use crate::stats_routes;
use crate::stream_line::{self, AfterLanes, LineRequest, MatchupLine, Stage};
use crate::stream_plan::{plan_streams, Plan, PlanRequest};
use crate::stream_routes;
use crate::terminal_routes;
use crate::trade_find::{self, TradeRequest};
use crate::week_routes;

/// Requests carry every player's values for a window: allow more than axum's 2 MB default.
const BODY_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct Config {
    /// The shared token every /v1 request must carry (`Authorization: Bearer <token>`). Unset, every
    /// /v1 request is refused: the service never runs open.
    pub token: Option<String>,
    /// Quick questions worked out at once, a few milliseconds each: one per CPU.
    pub permits: Arc<Semaphore>,
    /// Plans and searches worked out at once, up to seconds each: one per CPU but the last, so a burst
    /// queues instead of slowing every solve down, and a quick question never waits behind one.
    pub plans: Arc<Semaphore>,
    /// The pricing engine, when the service has a database to read (`DATABASE_URL`).
    pub engine: Option<Arc<Engine>>,
}

impl Config {
    pub fn from_env() -> Self {
        let token = std::env::var("FEATURES_TOKEN").ok().filter(|t| !t.is_empty());
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        Self::new(token, cpus, None)
    }

    pub fn new(token: Option<String>, cpus: usize, engine: Option<Arc<Engine>>) -> Self {
        let plans = cpus.saturating_sub(1).max(1);
        Config { token, permits: Arc::new(Semaphore::new(cpus)), plans: Arc::new(Semaphore::new(plans)), engine }
    }
}

/// The deployed commit, as the api's /health reports its own.
pub fn version() -> String {
    std::env::var("RAILWAY_GIT_COMMIT_SHA").ok().map(|s| s.chars().take(7).collect()).unwrap_or_else(|| "dev".into())
}

pub fn router(config: Config) -> Router {
    // the token is checked before a body is read
    let v1 = Router::new()
        .route("/v1/stream/plan", post(stream_plan))
        .route("/v1/stream/line", post(line))
        .route("/v1/trades/find", post(trades))
        .route("/v1/league/projection", post(league_routes::projection))
        .route("/v1/league/values", post(league_routes::values))
        .route("/v1/league/move", post(league_routes::move_tested))
        .route("/v1/league/line", post(league_routes::line))
        .route("/v1/league/trades", post(league_routes::trades))
        .route("/v1/boards/daily", post(board_routes::daily_boards))
        .route("/v1/boards/standard", post(board_routes::standard_ranks))
        .route("/v1/ledger/score", post(ledger_routes::ledger_score))
        .route("/v1/day/plan", post(day_routes::day_plan))
        .route("/v1/draft/board", post(draft_routes::draft_board))
        .route("/v1/draft/recap", post(draft_routes::draft_recap))
        .route("/v1/draft/mock", post(draft_routes::draft_mock))
        .route("/v1/stats/categories", post(stats_routes::stats_categories))
        .route("/v1/streamers/rank", post(stream_routes::streamers_rank))
        .route("/v1/players/season", post(stream_routes::players_season))
        .route("/v1/matchup/whatif", post(matchup_routes::matchup_whatif))
        .route("/v1/games/chance", post(game_routes::game_chance))
        .route("/v1/lines", post(engine_routes::lines))
        .route("/v1/players/{id}/explain", get(engine_routes::explain))
        .route("/v1/state", get(engine_routes::state))
        .route("/v1/changes", get(engine_routes::changes))
        .route("/v1/rows", get(engine_routes::rows))
        .route("/v1/rerun", post(engine_routes::rerun))
        .route("/v1/morning", post(engine_routes::morning))
        .route("/v1/morning/try", post(engine_routes::morning_try))
        .route("/v1/morning/score", post(engine_routes::morning_score))
        .route("/v1/preseason", post(preseason_routes::preseason))
        .route("/v1/week", post(week_routes::week))
        .route("/v1/desk", post(desk_routes::desk))
        .route("/v1/desk/pool", post(desk_routes::market))
        .route("/v1/terminal/macro", post(terminal_routes::macro_picks))
        .route("/v1/terminal/read", post(terminal_routes::read))
        .route("/v1/terminal/plan", post(terminal_routes::write_plan))
        .route_layer(middleware::from_fn_with_state(config.clone(), require_token));
    Router::new()
        .route("/health", get(health))
        .route("/generate-lineup", post(retired))
        .merge(v1)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(config)
}

async fn require_token(State(config): State<Config>, req: Request, next: Next) -> Response {
    match refusal(&config, req.headers()) {
        Some(r) => r,
        None => next.run(req).await,
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "ok", "version": version()}))
}

/// The Go lineup generator's route. Its code stays in the repo, unbuilt; its callers are to be
/// deleted, and until then they get a clear answer instead of a timeout.
async fn retired() -> Response {
    error(StatusCode::GONE, "The lineup generator is retired: the stream planner replaces it")
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// Why a /v1 request is refused, if it is: no token on the service, or not the one it sent.
fn refusal(config: &Config, headers: &HeaderMap) -> Option<Response> {
    let Some(token) = &config.token else {
        return Some(error(StatusCode::SERVICE_UNAVAILABLE, "FEATURES_TOKEN is not set on this service"));
    };
    let sent = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    // compared in constant time
    if sent.len() == token.len() && sent.bytes().zip(token.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0 {
        None
    } else {
        Some(error(StatusCode::UNAUTHORIZED, "missing or wrong token"))
    }
}

async fn stream_plan(State(config): State<Config>, Json(req): Json<PlanRequest>) -> Response {
    let queued = Instant::now();
    let Ok(permit) = config.plans.clone().acquire_owned().await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "shutting down");
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let req = Arc::new(req);
    let job = req.clone();
    let started = Instant::now();
    // The permit goes with the solve: a caller that hangs up drops this handler, not the solve,
    // and the CPU stays taken until the solve ends.
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        plan_streams(&job)
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok(plan)) => {
            tracing::info!(
                event = "stream_plan",
                ms,
                waited_ms,
                spots = req.holders.len(),
                candidates = req.candidates.len(),
                days = req.rest_by_day.len(),
                optimal = plan.optimal,
                adds = plan.adds
            );
            Json(plan).into_response()
        }
        Ok(Err(e)) => {
            tracing::warn!(event = "stream_plan_refused", reason = %e.0);
            error(StatusCode::BAD_REQUEST, &e.0)
        }
        Err(e) => {
            tracing::error!(event = "stream_plan_failed", error = %e);
            error(StatusCode::INTERNAL_SERVER_ERROR, "the planner failed")
        }
    }
}

/// Why a solve gave no plan.
pub(crate) enum Failure {
    Refused(String),
    Shutdown,
    Failed(String),
}

impl Failure {
    pub(crate) fn respond(self, event: &str) -> Response {
        match self {
            Failure::Refused(reason) => {
                tracing::warn!(event = format!("{event}_refused"), reason = %reason);
                error(StatusCode::BAD_REQUEST, &reason)
            }
            Failure::Shutdown => error(StatusCode::SERVICE_UNAVAILABLE, "shutting down"),
            Failure::Failed(e) => {
                tracing::error!(event = format!("{event}_failed"), error = %e);
                error(StatusCode::INTERNAL_SERVER_ERROR, "the planner failed")
            }
        }
    }
}

/// One plan, solved once a CPU is free. The permit goes with the solve, as in `stream_plan`.
async fn solve(config: Config, job: PlanRequest) -> Result<Plan, Failure> {
    let permit = config.plans.clone().acquire_owned().await.map_err(|_| Failure::Shutdown)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        plan_streams(&job)
    })
    .await
    .map_err(|e| Failure::Failed(e.to_string()))?
    .map_err(|e| Failure::Refused(e.0))
}

/// Plans solved side by side, returned in the requests' order.
async fn solve_all(config: &Config, jobs: Vec<PlanRequest>) -> Result<Vec<Plan>, Failure> {
    let mut set = JoinSet::new();
    let n = jobs.len();
    for (i, job) in jobs.into_iter().enumerate() {
        let config = config.clone();
        set.spawn(async move { (i, solve(config, job).await) });
    }
    let mut plans: Vec<Option<Plan>> = (0..n).map(|_| None).collect();
    while let Some(done) = set.join_next().await {
        let (i, plan) = done.map_err(|e| Failure::Failed(e.to_string()))?;
        plans[i] = Some(plan?);
    }
    Ok(plans.into_iter().map(|p| p.expect("every plan solved")).collect())
}

/// One matchup's line: its lane counts solved side by side, then the bottom of its band. Returns
/// the solves it took.
async fn line_matchup(config: Config, req: Arc<LineRequest>, m: usize) -> Result<(MatchupLine, usize), Failure> {
    // the lineup math before the first solve runs off the async workers too, under a permit like
    // a solve, so a window of many matchups can't start more of them than there are CPUs; the
    // permit is let go before the solves, which take their own
    let start = {
        let req = req.clone();
        let permit = config.plans.clone().acquire_owned().await.map_err(|_| Failure::Shutdown)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            stream_line::start(&req, m)
        })
        .await
        .map_err(|e| Failure::Failed(e.to_string()))?
    };
    let mut job = match start {
        Stage::Done(line) => return Ok((line, 0)),
        Stage::Lanes(job) => job,
    };
    let requests = std::mem::take(&mut job.requests);
    let solves = requests.len();
    let plans = solve_all(&config, requests).await?;
    match job.after_lanes(&req, plans) {
        AfterLanes::Done(line) => Ok((line, solves)),
        AfterLanes::Low(low) => {
            let plan = solve(config, low.request.clone()).await?;
            Ok((low.finish(&req, plan), solves + 1))
        }
    }
}

/// A window's lines, one per matchup, every matchup and every lane count in it solved at once; and
/// the solves it took. The request must have passed `stream_line::check`.
pub(crate) async fn solve_line(config: &Config, req: Arc<LineRequest>) -> Result<(Vec<MatchupLine>, usize), Failure> {
    let mut set = JoinSet::new();
    for m in 0..req.matchups.len() {
        let (config, req) = (config.clone(), req.clone());
        set.spawn(async move { (m, line_matchup(config, req, m).await) });
    }
    let mut lines: Vec<Option<MatchupLine>> = (0..req.matchups.len()).map(|_| None).collect();
    let mut solves = 0;
    while let Some(done) = set.join_next().await {
        let (m, answered) = done.map_err(|e| Failure::Failed(e.to_string()))?;
        let (line, n) = answered?;
        lines[m] = Some(line);
        solves += n;
    }
    Ok((lines.into_iter().map(|l| l.expect("every matchup answered")).collect(), solves))
}

/// The streaming line for a window: every matchup, and every lane count in it, solved at once.
async fn line(State(config): State<Config>, Json(req): Json<LineRequest>) -> Response {
    if let Err(e) = stream_line::check(&req) {
        return Failure::Refused(e.0).respond("stream_line");
    }
    let started = Instant::now();
    let req = Arc::new(req);
    let (lines, solves) = match solve_line(&config, req.clone()).await {
        Ok(done) => done,
        Err(failure) => return failure.respond("stream_line"),
    };
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "stream_line",
        ms,
        matchups = req.matchups.len(),
        solves,
        players = req.players.len(),
        free_agents = req.free_agents.len(),
        days = req.days.len()
    );
    Json(json!({"matchups": lines, "solves": solves, "ms": ms})).into_response()
}

/// The trades both sides gain from: one search, on a CPU of its own as a solve is.
async fn trades(State(config): State<Config>, Json(req): Json<TradeRequest>) -> Response {
    if let Err(e) = trade_find::check(&req) {
        return Failure::Refused(e.0).respond("trades_find");
    }
    let queued = Instant::now();
    let Ok(permit) = config.plans.clone().acquire_owned().await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "shutting down");
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let req = Arc::new(req);
    let job = req.clone();
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        trade_find::find_trades(&job)
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok(found)) => {
            tracing::info!(
                event = "trades_find",
                ms,
                waited_ms,
                rosters = req.rosters.len(),
                players = req.players.len(),
                free_agents = req.free_agents.len(),
                days = req.days,
                tried = found.tried,
                valued = found.valued,
                lineups = found.lineups_valued,
                kept = found.trades.len(),
                complete = found.complete
            );
            let mut body = serde_json::to_value(&found).expect("an answer serializes");
            body["ms"] = json!(ms);
            Json(body).into_response()
        }
        Ok(Err(e)) => Failure::Refused(e.0).respond("trades_find"),
        Err(e) => Failure::Failed(e.to_string()).respond("trades_find"),
    }
}
