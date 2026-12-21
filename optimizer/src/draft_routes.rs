//! The Draft lab's routes ("Facts in Python, processing in Rust", step 5): the board (5a), and the
//! draft recap and the mock seats' picks (5b).
//!
//! - `POST /v1/draft/board`: one room's facts as the backend reads them
//!   (`fantasy::draft::DraftRequest`: the league's scoring and lineup, the pool before this season's
//!   games, this season's rows, ESPN's market facts, the calendar, who is drafted and whose pick is
//!   next) -> every player valued the way the league scores, his place on the big board and in this
//!   room, the league's playoff weeks, the roster's category needs and lineup congestion, and the
//!   five pick cards with every term of the score (`fantasy::draft::board`). The backend lays the
//!   answer out in rows and sorts them.
//! - `POST /v1/draft/recap`: the same facts (`board`) and the picks as recorded -> what each pick
//!   was worth against our board and ESPN's, every seat's grade, and where the drafted rosters
//!   would finish (`fantasy::recap::recap`). The pool is valued on the board's own ladder, so a
//!   recap and its room agree about every player.
//! - `POST /v1/draft/mock`: the turns to play, what each seat holds, the caps, and the queue the
//!   seats draft from (the market's, or `board` when there is no market snapshot) -> the picks the
//!   empty seats make, and where a run stopped short (`fantasy::mock::simulate`). The draw for a
//!   pick is the one the backend's Python made, so a room replays pick for pick.
//!
//! Before opening night a request carries every fact, so a route answers with the engine off and
//! `engine: null`. A board held in season (`first_day`) is priced from the engine's state in
//! process: its lines and each player's chance for every game left. A state that can't price the
//! day (another season's, or more than two days old) leaves the board on the blend of projection
//! and season, as a morning with no projection always did, with `engine: null`. With no state at
//! all an in-season board answers 503. Every answer carries `ms`. A request the backend never
//! sends answers 400 `DRAFT_BAD_REQUEST`. The backend shows either as an error: it has no Python
//! of its own for these since step 5d.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use engine::contract;
use fantasy::draft::{board, live_from, DraftRequest, Live};
use fantasy::mock::{simulate, MockRequest};
use fantasy::recap::{recap, RecapRequest};
use fantasy::Refused;
use serde_json::{json, Value};

use crate::board_routes::{error, to_json};
use crate::server::Config;
use crate::stream_routes::engine_json;

const BAD: &str = "DRAFT_BAD_REQUEST";

/// The engine's state for a question about `board`: only a board held in season reads it. Err is
/// why there is none, for the 503 the backend shows as an error.
fn state_for(config: &Config, board: Option<&DraftRequest>) -> Result<Option<Arc<contract::State>>, String> {
    if board.and_then(|b| b.first_day).is_none() {
        return Ok(None);
    }
    match config.engine.as_ref().and_then(|e| e.current()) {
        Some(state) => Ok(Some(state)),
        None => {
            let why = match config.engine.as_ref() {
                Some(engine) => engine.problem().unwrap_or_else(|| "no state built yet".into()),
                None => "no DATABASE_URL on this service".into(),
            };
            Err(format!("an in-season board needs the engine's state: {why}"))
        }
    }
}

fn no_state(why: &str) -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE, why, None)
}

/// The state's rows as `board` reads them, when the state can price its day.
fn live_for(state: Option<&contract::State>, board: Option<&DraftRequest>) -> Option<Live> {
    let board = board?;
    live_from(state?, &board.season, board.first_day?)
}

/// What a draft question worked out: its answer, and whether the engine's rows priced it.
struct Worked {
    body: Value,
    /// The state, when its rows priced the answer: a stale one left the board on the blend.
    state: Option<Arc<contract::State>>,
    ms: f64,
    waited_ms: f64,
}

/// One draft question worked out on a CPU of its own. `work` reads the state and says whether its
/// rows priced the answer. Err is the response for a question that was refused or failed.
async fn worked<F>(
    config: Config,
    event: &'static str,
    state: Option<Arc<contract::State>>,
    work: F,
) -> Result<Worked, Box<Response>>
where
    F: FnOnce(Option<&contract::State>) -> Result<(Value, bool), Refused> + Send + 'static,
{
    let queued = Instant::now();
    let Ok(permit) = config.permits.clone().acquire_owned().await else {
        return Err(Box::new(error(StatusCode::SERVICE_UNAVAILABLE, "shutting down", None)));
    };
    let waited_ms = queued.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let job = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work(job.as_deref())
    })
    .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(Ok((mut body, priced))) => {
            let state = state.filter(|_| priced);
            body["engine"] = engine_json(state.as_deref());
            body["ms"] = json!(ms);
            Ok(Worked { body, state, ms, waited_ms })
        }
        Ok(Err(refused)) => {
            tracing::warn!(event = format!("{event}_refused"), code = %refused.code, reason = %refused.message);
            Err(Box::new(error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code))))
        }
        Err(e) => {
            tracing::error!(event = format!("{event}_failed"), error = %e);
            Err(Box::new(error(StatusCode::INTERNAL_SERVER_ERROR, "the draft question failed", None)))
        }
    }
}

fn count(body: &Value, key: &str) -> usize {
    body[key].as_array().map_or(0, Vec::len)
}

pub async fn draft_board(State(config): State<Config>, req: Result<Json<DraftRequest>, JsonRejection>) -> Response {
    const EVENT: &str = "draft_board";
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let state = match state_for(&config, Some(&req)) {
        Ok(state) => state,
        Err(why) => return no_state(&why),
    };
    let players = req.players.len();
    let work = move |state: Option<&contract::State>| {
        let live = live_for(state, Some(&req));
        let answer = board(&req, live.as_ref())?;
        let priced = answer.in_season.as_ref().is_some_and(|s| s.live_as_of.is_some());
        to_json(answer).map(|body| (body, priced))
    };
    match worked(config, EVENT, state, work).await {
        Ok(Worked { body, state, ms, waited_ms }) => {
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                players,
                valued = count(&body, "players"),
                state = state.as_ref().map(|s| s.version),
                as_of = state.as_ref().map(|s| s.as_of.to_string())
            );
            Json(body).into_response()
        }
        Err(response) => *response,
    }
}

pub async fn draft_recap(State(config): State<Config>, req: Result<Json<RecapRequest>, JsonRejection>) -> Response {
    const EVENT: &str = "draft_recap";
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let state = match state_for(&config, Some(&req.board)) {
        Ok(state) => state,
        Err(why) => return no_state(&why),
    };
    let picks = req.picks.len();
    let work = move |state: Option<&contract::State>| {
        let live = live_for(state, Some(&req.board));
        let answer = recap(&req, live.as_ref())?;
        let priced = answer.live_as_of.is_some();
        to_json(answer).map(|body| (body, priced))
    };
    match worked(config, EVENT, state, work).await {
        Ok(Worked { body, state, ms, waited_ms }) => {
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                picks,
                seats = count(&body, "seats"),
                unscored = body["unscored"].as_u64(),
                graded_by = body["graded_by"].as_str(),
                state = state.as_ref().map(|s| s.version),
                as_of = state.as_ref().map(|s| s.as_of.to_string())
            );
            Json(body).into_response()
        }
        Err(response) => *response,
    }
}

pub async fn draft_mock(State(config): State<Config>, req: Result<Json<MockRequest>, JsonRejection>) -> Response {
    const EVENT: &str = "draft_mock";
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    // the room's board orders the queue only when there is no market to draft by
    let own_board = req.candidates.is_none();
    let state = match state_for(&config, req.board.as_ref().filter(|_| own_board)) {
        Ok(state) => state,
        Err(why) => return no_state(&why),
    };
    let (session, turns) = (req.session_id, req.turns.len());
    let work = move |state: Option<&contract::State>| {
        let live = live_for(state, req.board.as_ref().filter(|_| own_board));
        let answer = simulate(&req, live.as_ref())?;
        let priced = answer.live_as_of.is_some();
        to_json(answer).map(|body| (body, priced))
    };
    match worked(config, EVENT, state, work).await {
        Ok(Worked { body, state, ms, waited_ms }) => {
            tracing::info!(
                event = EVENT,
                ms,
                waited_ms,
                session,
                turns,
                picks = count(&body, "picks"),
                stopped = body["stopped"]["reason"].as_str(),
                by_value = body["by_value"].as_bool(),
                state = state.as_ref().map(|s| s.version),
                as_of = state.as_ref().map(|s| s.as_of.to_string())
            );
            Json(body).into_response()
        }
        Err(response) => *response,
    }
}
