//! The stats rankings' route ("Facts in Python, processing in Rust", step 5c).
//!
//! - `POST /v1/stats/categories`: a pool of stat lines per game as the backend reads them (a
//!   rolling window's, the season's or last season's), the categories to score, and optionally a
//!   matchup's projected totals (`fantasy::stats::StatsRequest`) -> every player's z-score per
//!   category, the score they sum to, the category value on the fantasy-points scale, and with a
//!   matchup the value leaned toward its close categories, best first (`fantasy::stats::scores`).
//!   Scout's stats boards, a league's rankings, the streamer list's recent value in a category
//!   league and Dime's matchup-weighted stream plans stand on it; the backend lays the rows out.
//!
//! It reads nothing: the request carries every fact, so it answers with the engine off too. The
//! answer carries `ms`. A request the backend never sends answers 400 `STATS_BAD_REQUEST`, which
//! the backend shows as an error: it has no Python scorer of its own since step 5d.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use fantasy::stats::{scores, StatsRequest};

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub async fn stats_categories(
    State(config): State<Config>,
    req: Result<Json<StatsRequest>, JsonRejection>,
) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some("STATS_BAD_REQUEST")),
    };
    let rows = req.rows.len();
    respond(config, "stats_categories", rows, move || scores(&req).and_then(to_json)).await
}
