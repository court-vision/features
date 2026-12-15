//! The matchup's what-if and win chance ("Facts in Python, processing in Rust", step 4c).
//!
//! - `POST /v1/matchup/whatif`: a points matchup as the backend reads it (the scores so far, both
//!   rosters with their game days left and our stored averages, who counts) and the league's weights,
//!   with Dime's moves (the players added and the drops, each from its day) -> both sides' projected
//!   finals, yours before and after the moves, each move's games and points, and the chance the
//!   matchup is won before and after (`fantasy::matchup::answer`). Every game a player's engine prices
//!   counts its expected points. Dime's what-if tool reads it, and the Home desk's guess at a win
//!   chance (no moves) where the league projection has none. A category matchup (step 7b) also sends
//!   its categories and each side's totals so far, and gets each category's projected totals and
//!   records, with the categories' win chance.
//!
//! The answer carries `engine` and `ms`. Without an engine state every player counts his stored
//! average and `engine` is null, and the backend answers in Python. A request the backend never
//! sends answers 400 `MATCHUP_BAD_REQUEST`.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use fantasy::matchup::{answer, MatchupRequest, BAD};
use fantasy::price::Source;

use crate::board_routes::{error, to_json};
use crate::server::Config;
use crate::stream_routes::run;

const EVENT: &str = "matchup_whatif";

pub async fn matchup_whatif(
    State(config): State<Config>,
    req: Result<Json<MatchupRequest>, JsonRejection>,
) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    let moves = req.moves.len();
    let priced = |req: &MatchupRequest, source: Option<&dyn Source>| answer(req, source).and_then(to_json);
    match run(&config, req, EVENT, "the what-if", priced).await {
        Ok(r) => {
            let players = r.body["players"].as_u64().unwrap_or(0);
            let projected = r.body["priced"].as_u64().unwrap_or(0);
            tracing::info!(
                event = EVENT,
                ms = r.ms,
                waited_ms = r.waited_ms,
                players,
                projected,
                moves,
                state = r.state,
                as_of = r.as_of
            );
            Json(r.body).into_response()
        }
        Err(response) => *response,
    }
}
