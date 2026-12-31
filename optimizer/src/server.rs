//! The HTTP side: `/health`, `/v1/stream/plan`, `/v1/stream/line`, `/v1/trades/find`, the league
//! routes (`league_routes`, the line and trades among them), the standard boards
//! (`board_routes`), the move ledger's scoring (`ledger_routes`), the day's lineup (`day_routes`),
//! the streamer list, the day's swap and a board's season prices (`stream_routes`), the matchup's
//! what-if and win chance (`matchup_routes`), an NBA game's win chance as it ran (`game_routes`), the
//! Draft lab's board, recap and mock seats (`draft_routes`), the stats rankings' category scores
//! (`stats_routes`), a team's matchup week (`week_routes`), the Week desk (`desk_routes`), the
//! terminal's macros, reads and plans (`terminal_routes`), the preseason projection
//! (`preseason_routes`), and the pricing engine's contract (`engine_routes`).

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

use crate::answer::{Answer, Refusal, WithMs};
use crate::board_routes;
use crate::contract::Routes;
use crate::day_routes;
use crate::desk_routes;
use crate::draft_routes;
use crate::engine_routes;
use crate::game_routes;
use crate::heap::Plans;
use crate::league_routes;
use crate::ledger_routes;
use crate::matchup_routes;
use crate::preseason_routes;
use crate::shared_lines::{SharedLines, Solved};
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
    pub plans: Plans,
    /// The streaming lines asked for lately, so the same question is solved once.
    pub lines: SharedLines,
    /// The pricing engine, when the service has a database to read (`DATABASE_URL`).
    pub engine: Option<Arc<Engine>>,
    /// Football's prices, from the same database.
    pub football: Option<Arc<football::service::Pricing>>,
    /// Baseball's.
    pub baseball: Option<Arc<baseball::service::Pricing>>,
}

impl Config {
    pub fn from_env() -> Self {
        let token = std::env::var("FEATURES_TOKEN").ok().filter(|t| !t.is_empty());
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        Self::new(token, cpus, None)
    }

    pub fn new(token: Option<String>, cpus: usize, engine: Option<Arc<Engine>>) -> Self {
        let plans = cpus.saturating_sub(1).max(1);
        Config {
            token,
            permits: Arc::new(Semaphore::new(cpus)),
            plans: Plans::new(plans),
            lines: SharedLines::default(),
            engine,
            football: None,
            baseball: None,
        }
    }
}

/// The deployed commit, as the api's /health reports its own.
pub fn version() -> String {
    std::env::var("RAILWAY_GIT_COMMIT_SHA").ok().map(|s| s.chars().take(7).collect()).unwrap_or_else(|| "dev".into())
}

/// Every route behind the token. `post` lists one in the contract, which the types of the services
/// that call this one are generated from: a route that any of them calls goes there.
pub fn routes() -> Routes {
    Routes::default()
        .post("/v1/stream/plan", "stream_plan", stream_plan)
        .post("/v1/league/projection", "league_projection", league_routes::projection)
        .post("/v1/league/values", "league_values", league_routes::values)
        .post("/v1/league/move", "league_move", league_routes::move_tested)
        .post("/v1/league/line", "league_line", league_routes::line)
        .post("/v1/league/trades", "league_trades", league_routes::trades)
        .post("/v1/boards/daily", "boards_daily", board_routes::daily_boards)
        .post("/v1/boards/standard", "boards_standard", board_routes::standard_ranks)
        .post("/v1/ledger/score", "ledger_score", ledger_routes::ledger_score)
        .post("/v1/day/plan", "day_plan", day_routes::day_plan)
        .post("/v1/draft/board", "draft_board", draft_routes::draft_board)
        .post("/v1/draft/recap", "draft_recap", draft_routes::draft_recap)
        .post("/v1/draft/mock", "draft_mock", draft_routes::draft_mock)
        .post("/v1/stats/categories", "stats_categories", stats_routes::stats_categories)
        .post("/v1/streamers/rank", "streamers_rank", stream_routes::streamers_rank)
        .post("/v1/players/season", "players_season", stream_routes::players_season)
        .post("/v1/matchup/whatif", "matchup_whatif", matchup_routes::matchup_whatif)
        .post("/v1/games/chance", "games_chance", game_routes::game_chance)
        .post("/v1/lines", "lines", engine_routes::lines)
        .post("/v1/morning", "morning", engine_routes::morning)
        .post("/v1/morning/try", "morning_try", engine_routes::morning_try)
        .post("/v1/morning/score", "morning_score", engine_routes::morning_score)
        .post("/v1/notes/standing", "notes_standing", engine_routes::notes_standing)
        .post("/v1/status/fit", "status_fit", engine_routes::status_fit)
        .post("/v1/refit", "refit", engine_routes::refit)
        .post("/v1/refit/trial", "refit_trial", engine_routes::refit_trial)
        .post("/v1/rerun", "rerun", engine_routes::rerun)
        .post("/v1/experiments", "experiments", engine_routes::experiments)
        .post("/v1/preseason", "preseason", preseason_routes::preseason)
        .post("/v1/week", "team_week", week_routes::week)
        .post("/v1/desk", "week_desk", desk_routes::desk)
        .post("/v1/desk/pool", "week_desk_market", desk_routes::market)
        .post("/v1/terminal/macro", "terminal_macro", terminal_routes::macro_picks)
        .post("/v1/terminal/read", "terminal_read", terminal_routes::read)
        .post("/v1/terminal/plan", "terminal_plan", terminal_routes::write_plan)
        // no code calls these: a person looking into the engine or an optimizer does
        .unlisted("/v1/stream/line", post(line))
        .unlisted("/v1/trades/find", post(trades))
        .unlisted("/v1/players/{id}/explain", get(engine_routes::explain))
        .unlisted("/v1/state", get(engine_routes::state))
        .unlisted("/v1/changes", get(engine_routes::changes))
        .unlisted("/v1/rows", get(engine_routes::rows))
}

pub fn router(config: Config) -> Router {
    // the token is checked before a body is read
    let v1 = routes().router().route_layer(middleware::from_fn_with_state(config.clone(), require_token));
    let all = Router::new()
        .route("/health", get(health))
        .route("/hardware", metrics_client::serve_hardware())
        .merge(v1)
        .layer(DefaultBodyLimit::max(BODY_LIMIT));
    // around everything, so a refused token is measured too
    metrics_client::requests(all.with_state(config))
}

async fn require_token(State(config): State<Config>, req: Request, next: Next) -> Response {
    match refusal(&config, req.headers()) {
        Some(refused) => refused.into_response(),
        None => next.run(req).await,
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "ok", "version": version()}))
}

/// Why a /v1 request is refused, if it is: no token on the service, or not the one it sent.
fn refusal(config: &Config, headers: &HeaderMap) -> Option<Refusal> {
    let Some(token) = &config.token else {
        return Some(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "FEATURES_TOKEN is not set on this service"));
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
        Some(Refusal::new(StatusCode::UNAUTHORIZED, "missing or wrong token"))
    }
}

async fn stream_plan(State(config): State<Config>, Json(req): Json<PlanRequest>) -> Answer<Plan> {
    let queued = Instant::now();
    let Ok(permit) = config.plans.turn().await else {
        return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "shutting down"));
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
            Ok(Json(plan))
        }
        Ok(Err(e)) => {
            tracing::warn!(event = "stream_plan_refused", reason = %e.0);
            Err(Refusal::new(StatusCode::BAD_REQUEST, &e.0))
        }
        Err(e) => {
            tracing::error!(event = "stream_plan_failed", error = %e);
            Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "the planner failed"))
        }
    }
}

/// Why a solve gave no plan.
#[derive(Clone, Debug)]
pub(crate) enum Failure {
    Refused(String),
    Shutdown,
    Failed(String),
}

impl Failure {
    pub(crate) fn refusal(self, event: &str) -> Refusal {
        match self {
            Failure::Refused(reason) => {
                tracing::warn!(event = format!("{event}_refused"), reason = %reason);
                Refusal::new(StatusCode::BAD_REQUEST, &reason)
            }
            Failure::Shutdown => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "shutting down"),
            Failure::Failed(e) => {
                tracing::error!(event = format!("{event}_failed"), error = %e);
                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "the planner failed")
            }
        }
    }
}

/// One plan, solved once a CPU is free. The permit goes with the solve, as in `stream_plan`.
async fn solve(config: Config, job: PlanRequest) -> Result<Plan, Failure> {
    let permit = config.plans.turn().await.map_err(|_| Failure::Shutdown)?;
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

/// The line of a request of one matchup: its lane counts solved side by side, then the bottom of its band.
async fn line_matchup(config: Config, req: Arc<LineRequest>) -> Result<Solved, Failure> {
    // the lineup math before the first solve runs off the async workers too, under a permit like
    // a solve, so a window of many matchups can't start more of them than there are CPUs; the
    // permit is let go before the solves, which take their own
    let start = {
        let req = req.clone();
        let permit = config.plans.turn().await.map_err(|_| Failure::Shutdown)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            stream_line::start(&req, 0)
        })
        .await
        .map_err(|e| Failure::Failed(e.to_string()))?
    };
    let mut job = match start {
        Stage::Done(line) => return Ok(Solved { line, solves: 0, proven: true }),
        Stage::Lanes(job) => job,
    };
    let requests = std::mem::take(&mut job.requests);
    let solves = requests.len();
    let plans = solve_all(&config, requests).await?;
    let proven = plans.iter().all(|plan| plan.optimal);
    match job.after_lanes(&req, plans) {
        AfterLanes::Done(line) => Ok(Solved { line, solves, proven }),
        AfterLanes::Low(low) => {
            let plan = solve(config, low.request.clone()).await?;
            let proven = proven && plan.optimal;
            Ok(Solved { line: low.finish(&req, plan), solves: solves + 1, proven })
        }
    }
}

/// A window's lines.
pub(crate) struct WindowLines {
    /// One per matchup, in the window's order.
    pub matchups: Vec<MatchupLine>,
    /// The plans behind them.
    pub solves: usize,
    /// The matchups another ask had solved, or was solving (`shared_lines`).
    pub shared: usize,
}

/// A window's lines, every matchup and every lane count in it solved at once, but for the matchups
/// another ask already had. The request must have passed `stream_line::check`.
pub(crate) async fn solve_line(config: &Config, req: &LineRequest) -> Result<WindowLines, Failure> {
    let mut set = JoinSet::new();
    for m in 0..req.matchups.len() {
        let (config, part) = (config.clone(), req.part(m));
        set.spawn(async move { (m, config.lines.answer(part, |part| line_matchup(config.clone(), part)).await) });
    }
    let mut lines: Vec<Option<MatchupLine>> = (0..req.matchups.len()).map(|_| None).collect();
    let (mut solves, mut shared) = (0, 0);
    while let Some(done) = set.join_next().await {
        let (m, (answered, known)) = done.map_err(|e| Failure::Failed(e.to_string()))?;
        let solved = answered?;
        lines[m] = Some(solved.line);
        solves += solved.solves;
        shared += usize::from(known);
    }
    let matchups = lines.into_iter().map(|l| l.expect("every matchup answered")).collect();
    Ok(WindowLines { matchups, solves, shared })
}

/// The streaming line for a window: every matchup, and every lane count in it, solved at once.
async fn line(State(config): State<Config>, Json(req): Json<LineRequest>) -> Result<Response, Refusal> {
    let refused = |failure: Failure| failure.refusal("stream_line");
    stream_line::check(&req).map_err(|e| refused(Failure::Refused(e.0)))?;
    let started = Instant::now();
    let WindowLines { matchups, solves, shared } = solve_line(&config, &req).await.map_err(refused)?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "stream_line",
        ms,
        matchups = req.matchups.len(),
        solves,
        shared,
        players = req.players.len(),
        free_agents = req.free_agents.len(),
        days = req.days.len()
    );
    Ok(Json(json!({"matchups": matchups, "solves": solves, "ms": ms})).into_response())
}

/// The trades both sides gain from: one search, on a CPU of its own as a solve is.
async fn trades(State(config): State<Config>, Json(req): Json<TradeRequest>) -> Result<Response, Refusal> {
    let refused = |failure: Failure| failure.refusal("trades_find");
    trade_find::check(&req).map_err(|e| refused(Failure::Refused(e.0)))?;
    let queued = Instant::now();
    let Ok(permit) = config.plans.turn().await else {
        return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "shutting down"));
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
            Ok(Json(WithMs { answer: found, ms }).into_response())
        }
        Ok(Err(e)) => Err(refused(Failure::Refused(e.0))),
        Err(e) => Err(refused(Failure::Failed(e.to_string()))),
    }
}
