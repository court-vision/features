//! The HTTP side: `/health`, `/v1/stream/plan`, and a 410 where the Go lineup generator answered.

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

use crate::stream_plan::{plan_streams, PlanRequest};

/// Requests carry every player's values for a window: allow more than axum's 2 MB default.
const BODY_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct Config {
    /// The shared token every /v1 request must carry (`Authorization: Bearer <token>`). Unset, every
    /// /v1 request is refused: the service never runs open.
    pub token: Option<String>,
    /// Solves run at once: one per CPU, so a burst queues instead of slowing every solve down.
    pub permits: Arc<Semaphore>,
}

impl Config {
    pub fn from_env() -> Self {
        let token = std::env::var("FEATURES_TOKEN").ok().filter(|t| !t.is_empty());
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        Config { token, permits: Arc::new(Semaphore::new(cpus)) }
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
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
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
