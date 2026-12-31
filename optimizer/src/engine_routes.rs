//! The pricing engine's contract, served beside the optimizers (the "Pricing engine service" plan):
//! `POST /v1/lines`, `GET /v1/players/{id}/explain`, `GET /v1/state`,
//! `GET /v1/changes?since=<version>` and `GET /v1/rows`, each answered from one state, the newest the
//! engine built; and `POST /v1/rerun`, which gofer calls with the events it routes to the
//! engine. Without a database URL the engine never runs: the reads answer 503, and a rerun answers
//! 200 with nothing done, so its events do not pile up.
//!
//! Four more are the data platform's ("Facts in Python, processing in Rust", step 6a), and each is
//! built from what the tables hold when it is asked, for the day it names, not from that state:
//!
//! - `POST /v1/morning` (`engine::morning::MorningRequest`): every player's row for a morning as
//!   `nba.player_projections` stores it, on the notes written by hand, with the analyst's under
//!   them, or both from the one read. The morning pipeline and the analyst store what it answers.
//! - `POST /v1/morning/try` (`engine::morning::TryRequest`): one player as he stands and as a note
//!   would leave him, for the projections editor's preview.
//!
//! - `POST /v1/notes/standing` (`engine::morning::StandingRequest`): which parts of some stored notes still
//!   hold on a morning, for the editor's page and the analyst.
//! - `POST /v1/status/fit` (`engine::status_fit::StatusFitRequest`): the chance behind each injury status,
//!   fitted on what players with one went on to do. The morning pipeline stores it before it asks for the
//!   day, which prices on the newest one adopted.
//!
//! A request they never send answers 400; with the engine off, or the tables unreadable, 503, and
//! the data platform's run fails so that the next one asks again. Neither stores anything, and
//! neither moves the state the other routes answer from.
//!
//! `POST /v1/experiments` (`engine::experiments`) tells what has been tried on the model and what came
//! of it, from the files this build carries: it reads no table and no state.
//!
//! `POST /v1/refit` (`engine::fit::RefitRequest`) fits the model's numbers again on past seasons and
//! says whether what comes out may go live. It is minutes of work, one at a time (409 beside another),
//! and it changes nothing: the data platform stores the answer in `nba.model_versions`, and once a
//! version there is adopted, every build prices on it. `POST /v1/refit/trial`
//! (`engine::fit::trial::TrialRequest`) holds such a version to the one in force on the nights since it
//! was made, and says whether it did harm. It changes nothing either.
//!
//! `POST /v1/morning/score` (`engine::scorecard::ScoreRequest`) says how a stored morning did: the
//! rows of that morning and a night's box scores, both in the request, in; how far off the rows
//! were out. Who each night was against is read from the inputs saved with that morning, so that a line
//! is judged as it was told. It still answers with the engine off, on the rows as they are.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::NaiveDate;
use engine::contract::{self, Basis, LinesRequest, LinesResponse, StateRef};
use engine::experiments::{ExperimentsAnswer, ExperimentsRequest};
use engine::fit::trial::{Trial, TrialRequest};
use engine::fit::{Refit, RefitRequest};
use engine::morning::{self, MorningAnswer, MorningRequest, StandingAnswer, StandingRequest, TryAnswer, TryRequest};
use engine::replay::saved::Saved;
use engine::scorecard::{self, ScoreAnswer, ScoreRequest};
use engine::service::{Engine, NoRefit, Reads, Refreshed};
use engine::status_fit::{StatusFit, StatusFitRequest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sport::pricing::{self, Built, Model, Pricing};
use sport::Sport;

use crate::answer::{Answer, Refusal, WithBuild};
use crate::contract::OrNone;
use crate::heap::give_back;
use crate::server::Config;

/// The threads a refit gets at most.
const REFIT_THREADS: usize = 4;

fn unavailable(why: &str) -> Refusal {
    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, why)
}

fn bad(why: &str) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, why)
}

/// The engine, or why there is none to answer from.
fn engine_of(config: &Config) -> Result<&Arc<Engine>, Refusal> {
    config.engine.as_ref().ok_or_else(|| unavailable("the engine is off: no DATABASE_URL on this service"))
}

fn current(config: &Config) -> Result<Arc<contract::State>, Refusal> {
    let engine = engine_of(config)?;
    engine.current().ok_or_else(|| {
        let why = engine.problem().unwrap_or_else(|| "no state built yet".into());
        unavailable(&format!("the engine has no state: {why}"))
    })
}

pub async fn lines(State(config): State<Config>, Json(req): Json<LinesRequest>) -> Answer<LinesResponse> {
    let state = current(&config)?;
    contract::lines(&state, &req).map(Json).map_err(|refused| bad(&refused.reason))
}

pub async fn explain(State(config): State<Config>, Path(player_id): Path<i64>) -> Result<Response, Refusal> {
    let state = current(&config)?;
    match contract::explain(&state, player_id) {
        Some(answer) => Ok(Json(answer).into_response()),
        None => {
            let why = "no projection: not on a team's roster and no preseason projection";
            Err(Refusal::new(StatusCode::NOT_FOUND, why))
        }
    }
}

/// The state answered from, and the engine's last comparison with the stored snapshot.
pub async fn state(State(config): State<Config>) -> Result<Response, Refusal> {
    let engine = engine_of(&config)?;
    let state = current(&config)?;
    Ok(Json(json!({
        "state": contract::state_info(&state),
        "shadow": engine.shadow(),
        "problem": engine.problem(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct Since {
    since: u64,
}

pub async fn changes(State(config): State<Config>, Query(q): Query<Since>) -> Result<Response, Refusal> {
    let engine = engine_of(&config)?;
    // `since` first: states are published in rising order, so the current one read after it is
    // never older than it, even when a new state lands between the two reads
    let from = engine.state(q.since);
    let state = current(&config)?;
    match from {
        Some(from) => Ok(Json(contract::changes(&from, &state)).into_response()),
        None => Err(Refusal::new(StatusCode::GONE, "that state is no longer kept: ask for the current one's lines")),
    }
}

/// Every player's row as `nba.player_projections` stores it, from the state answering, with that
/// state: what the backend prices a board from on a matched morning.
pub async fn rows(State(config): State<Config>) -> Result<Response, Refusal> {
    let state = current(&config)?;
    Ok(Json(json!({
        "state": state.reference(),
        "rows": state.sorted_rows(),
    }))
    .into_response())
}

/// Why the engine is asked to price again. gofer's event bus sends the events it is for, and a durable
/// flow says only that it asks. Every call is answered alike (a new stored morning is built and
/// compared, anything else reruns on the day as it stands), so what is sent is only counted and named
/// in the log.
#[derive(Default, Deserialize, JsonSchema)]
pub struct RerunRequest {
    /// Whose prices: each sport has its own tables and its own state.
    #[serde(default)]
    sport: Sport,
    #[serde(default)]
    trigger: Option<String>,
    #[serde(default)]
    events: Vec<RerunEvent>,
}

/// An event a rerun is for, by its kind.
#[derive(Deserialize, JsonSchema)]
pub struct RerunEvent {
    #[serde(default)]
    kind: Option<String>,
}

/// What came of asking the engine to price again.
#[derive(Serialize, JsonSchema)]
pub struct RerunAnswer {
    /// Whether the engine has new prices to answer from. gofer has the night's kept when it does.
    new_prices: bool,
    /// Why nothing was done: the engine is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refreshed: Option<Refreshed>,
    /// The state the engine answers from now.
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<StateRef>,
    /// How many events were sent.
    events: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    ms: Option<f64>,
}

/// Rebuild from what the tables hold now, and answer once the new state is published: 200 with what
/// was done, 503 when the database could not be read (gofer asks again).
/// gofer's clock (the day turning) sends no body, until its event bus is gone.
pub async fn rerun(State(config): State<Config>, OrNone(req): OrNone<RerunRequest>) -> Answer<RerunAnswer> {
    let events = req.events.len();
    let mut kinds: Vec<&str> = req.events.iter().filter_map(|e| e.kind.as_deref()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    match req.sport {
        Sport::Nba => {}
        Sport::Nfl => return rerun_of(config.football.as_ref(), events, &kinds).await,
        Sport::Mlb => return rerun_of(config.baseball.as_ref(), events, &kinds).await,
    }
    let Some(engine) = config.engine.as_ref() else { return Ok(Json(nothing("engine off", events))) };
    let started = Instant::now();
    let done = engine.refresh().await;
    // a rebuild reads every table again, and frees most of what it read
    give_back();
    let done = done.map_err(|why| unavailable(&why))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_rerun_request",
        trigger = req.trigger.as_deref().unwrap_or("clock"),
        events,
        kinds = ?kinds,
        refreshed = ?done,
        ms,
    );
    let state = engine.current().map(|s| s.reference());
    let new_prices = done.published();
    Ok(Json(RerunAnswer { new_prices, skipped: None, refreshed: Some(done), state, events, ms: Some(ms) }))
}

/// The answer of a rerun that had nothing to build, and why.
fn nothing(skipped: &'static str, events: usize) -> RerunAnswer {
    RerunAnswer { new_prices: false, skipped: Some(skipped), refreshed: None, state: None, events, ms: None }
}

/// The same for a sport whose build has no stored morning to be held against.
async fn rerun_of<M: Model>(prices: Option<&Arc<Pricing<M>>>, events: usize, kinds: &[&str]) -> Answer<RerunAnswer> {
    let Some(prices) = prices else { return Ok(Json(nothing("engine off", events))) };
    let started = Instant::now();
    let done: Result<_, String> = prices.refresh().await;
    give_back();
    let done = done.map_err(|why| unavailable(&why))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(event = "rerun_request", sport = M::SPORT.key(), events, kinds = ?kinds, refreshed = ?done, ms);
    if done == pricing::Refreshed::NoSeason {
        return Ok(Json(nothing("no season in the tables yet", events)));
    }
    let state = prices.current().map(|s| StateRef {
        version: s.version,
        as_of: s.built.as_of(),
        built_at: s.built_at,
        stored_run: None,
        basis: Basis::Rerun,
        morning: None,
    });
    let new_prices = done == pricing::Refreshed::Published;
    Ok(Json(RerunAnswer { new_prices, skipped: None, refreshed: None, state, events, ms: Some(ms) }))
}

/// The reads of a morning built to order, and how long they took: 503 when the engine is off or
/// the tables can't be read.
async fn read(config: &Config, season: &str, as_of: NaiveDate, analyst: bool) -> Result<(Reads, f64), Refusal> {
    let engine = engine_of(config)?;
    let started = Instant::now();
    let reads = engine.read(season, as_of, analyst).await.map_err(|why| unavailable(&why))?;
    Ok((reads, started.elapsed().as_secs_f64() * 1000.0))
}

/// A build worked out on a CPU of its own, as a solve is, and how long it took.
async fn built<T, F>(config: &Config, work: F) -> Result<(T, f64), Refusal>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(unavailable("shutting down"));
    };
    let started = Instant::now();
    let answer = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|e| {
        tracing::error!(event = "engine_build_failed", error = %e);
        Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "the build failed")
    })?;
    Ok((answer, started.elapsed().as_secs_f64() * 1000.0))
}

/// A morning built to order: every player's row for the day named, on the notes asked for.
pub async fn morning(
    State(config): State<Config>,
    req: Result<Json<MorningRequest>, JsonRejection>,
) -> Answer<WithBuild<MorningAnswer>> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    req.check().map_err(|refused| bad(&refused.0))?;
    let (reads, read_ms) = read(&config, &req.season, req.as_of, req.reads_analyst()).await?;
    let (kinds, reading, saved) = (req.notes.clone(), req.reading, req.inputs);
    let work = move || {
        let Reads { inputs, coefficients } = reads;
        let answer = morning::morning(&inputs, &coefficients, &kinds, reading);
        MorningAnswer { inputs: saved.then(|| Saved::of(&inputs, &coefficients)), ..answer }
    };
    let (answer, build_ms) = built(&config, work).await?;
    // every build of a morning prices the same players
    let rows = answer.builds.hand.as_ref().or(answer.builds.analyst.as_ref()).map_or(0, |b| b.rows.len());
    tracing::info!(
        event = "engine_morning",
        season = %answer.season,
        as_of = %answer.as_of,
        notes = ?req.notes,
        reading = req.reading,
        inputs = req.inputs,
        players = rows,
        projected = answer.read.projected,
        lines = answer.read.lines,
        newest_line = ?answer.read.newest_line,
        status_table = ?answer.read.status_table,
        read_ms,
        build_ms,
    );
    Ok(Json(WithBuild { answer, read_ms, build_ms }))
}

/// One player as he stands and as a note would leave him: both sides null when the model does not
/// project him, which is an answer, not a failure.
pub async fn morning_try(
    State(config): State<Config>,
    req: Result<Json<TryRequest>, JsonRejection>,
) -> Answer<WithBuild<TryAnswer>> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    req.check().map_err(|refused| bad(&refused.0))?;
    let (reads, read_ms) = read(&config, &req.season, req.as_of, req.analyst_notes).await?;
    let (player_id, note) = (req.player_id, req.note.clone());
    let work = move || morning::tried(&reads.inputs, &reads.coefficients, player_id, note.as_ref());
    let (answer, build_ms) = built(&config, work).await?;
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
    Ok(Json(WithBuild { answer, read_ms, build_ms }))
}

/// Which parts of some notes still hold on a morning. Nothing is built for it.
pub async fn notes_standing(
    State(config): State<Config>,
    req: Result<Json<StandingRequest>, JsonRejection>,
) -> Answer<StandingAnswer> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    req.check().map_err(|refused| bad(&refused.0))?;
    let started = Instant::now();
    let answer = engine_of(&config)?.standings(&req).await.map_err(|why| unavailable(&why))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(event = "engine_notes_standing", as_of = %answer.as_of, notes = answer.standings.len(), ms);
    Ok(Json(answer))
}

/// The chance behind each injury status, fitted on the samples sent: a few thousand of them, so it runs on
/// the request's own thread.
pub async fn status_fit(
    State(config): State<Config>,
    req: Result<Json<StatusFitRequest>, JsonRejection>,
) -> Answer<StatusFit> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    let started = Instant::now();
    let answer = engine_of(&config)?.status_fit(&req).await.map_err(|why| unavailable(&why))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_status_fit",
        samples = req.samples.len(),
        test_players = answer.test_players,
        brier_fixed = ?answer.brier_fixed,
        brier_fitted = ?answer.brier_fitted,
        adopted = answer.adopted,
        ms,
    );
    Ok(Json(answer))
}

/// The ideas for the model, and every run of each on past seasons.
pub async fn experiments(req: Result<Json<ExperimentsRequest>, JsonRejection>) -> Answer<ExperimentsAnswer> {
    let Json(_) = req.map_err(|e| bad(&e.body_text()))?;
    Ok(Json(engine::experiments::bundled().clone()))
}

fn no_refit(why: NoRefit) -> Refusal {
    match why {
        NoRefit::Busy => Refusal::new(StatusCode::CONFLICT, "another refit is being worked out"),
        NoRefit::Unread(why) => unavailable(&why),
        NoRefit::Unfit(why) => Refusal::new(StatusCode::UNPROCESSABLE_ENTITY, &why),
    }
}

/// The model's numbers fitted again on past seasons, and how they did on seasons they had not seen.
/// Half the machine's CPUs at most: it runs beside everything else the service is asked.
pub async fn refit(State(config): State<Config>, req: Result<Json<RefitRequest>, JsonRejection>) -> Answer<Refit> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    req.check().map_err(|why| bad(&why))?;
    let engine = engine_of(&config)?;
    let threads = std::thread::available_parallelism().map_or(1, |cpus| (cpus.get() / 2).clamp(1, REFIT_THREADS));
    let started = Instant::now();
    let done = engine.refit(req, threads).await;
    give_back();
    let answer = done.map_err(no_refit)?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_refit",
        held_to = %answer.held_to,
        seasons = ?answer.seasons,
        nights = answer.nights,
        moved = answer.moved.len(),
        verdict = ?answer.verdict,
        passes = answer.passes,
        threads,
        ms,
    );
    Ok(Json(answer))
}

/// A refit beside the numbers in force, on the nights since it was made. A week of mornings, so one
/// thread is enough.
pub async fn refit_trial(
    State(config): State<Config>,
    req: Result<Json<TrialRequest>, JsonRejection>,
) -> Answer<Trial> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    req.check().map_err(|why| bad(&why))?;
    let started = Instant::now();
    let done = engine_of(&config)?.trial(req, 1).await;
    give_back();
    let answer = done.map_err(no_refit)?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_refit_trial",
        version = %answer.version,
        held_to = %answer.held_to,
        nights = answer.nights.len(),
        lines = answer.lines,
        outcome = ?answer.outcome,
        ms,
    );
    Ok(Json(answer))
}

/// A stored morning's rows against one night's box scores: how far off they were, and the steps behind
/// each line when they are asked for. Sums over a few hundred players, so they run on the request's own
/// thread with no permit; the steps, a few tenths of a second, on one that may block.
pub async fn morning_score(
    State(config): State<Config>,
    req: Result<Json<ScoreRequest>, JsonRejection>,
) -> Answer<ScoreAnswer> {
    let Json(req) = req.map_err(|e| bad(&e.body_text()))?;
    scorecard::check(&req).map_err(|refused| bad(&refused.reason))?;
    let started = Instant::now();
    let against = match &config.engine {
        Some(engine) => engine.nights_told(req.as_of, req.game_date).await.map_err(|why| unavailable(&why))?,
        None => HashMap::new(),
    };
    // a night's score stands without the steps behind its lines, so what stops them is said, not raised
    let climbs = match (&req.steps, &config.engine) {
        (None, _) => None,
        (Some(_), None) => Some(Err("the engine is off".to_string())),
        (Some(of), Some(engine)) => Some(engine.climbs(&of.season, req.as_of, req.game_date).await),
    };
    let found = climbs.as_ref().and_then(|climbs| climbs.as_ref().ok());
    let mut answer = scorecard::score(&req, &against, found).map_err(|refused| bad(&refused.reason))?;
    if let Some(Err(why)) = climbs {
        tracing::warn!(event = "engine_no_steps", as_of = %req.as_of, game_date = %req.game_date, why);
        answer.no_steps = Some(why);
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(
        event = "engine_morning_scored",
        as_of = %answer.as_of,
        game_date = %answer.game_date,
        players = answer.players,
        played = answer.played,
        sized = against.len(),
        ms,
    );
    Ok(Json(answer))
}
