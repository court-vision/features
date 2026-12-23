//! What the terminal asks of a team's week, worked out here so the shell (the web pane, the `cv` command
//! line) only prints it.
//!
//! The macros (`POST /v1/terminal/macro`): who `@fa:5`, `@worst`, `@out`, `@idle`, `@bench` and
//! `@opp` name on a team's week.
//!
//! And its writes' plans (`POST /v1/terminal/plan`): what `swap`, `start`, `bench`, `drop` and `add` would do
//! on the week, and the write that makes it, which the backend keeps for the send.
//!
//! The backend sends the facts it read for the week (`week`, as `/v1/week` takes them), the desk's own
//! (`desk`: stream lanes, pickups, protections, the pool's games), the free agents the search ranked
//! (`pool`) and the ask (`ask`: the macro, its count, the prompt's day, the reader's zone). The answer is
//! the players with a note each, or why the macro names nobody (`fantasy::terminal::macros`). An ask
//! that names a day the week doesn't have answers 422 `WEEK_BAD_ASK`, and facts no league has 400
//! `WEEK_BAD_REQUEST`, as `/v1/week`'s do.
//!
//! What it takes to manage the team day to day (`POST /v1/terminal/read`): the matchup spot against
//! spot, the free agents by what each adds, the roster, the night's games and the pickups, one ask at a
//! time (`fantasy::terminal::read`). It takes the same facts, and refuses the same way; a refusal's
//! message is the sentence the shell prints.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use fantasy::terminal::macros::{self, MacroRequest};
use fantasy::terminal::plans::{self, PlanRequest};
use fantasy::terminal::read::{self, ReadRequest};
use fantasy::week::{check_facts, BAD};

use crate::board_routes::{error, respond, to_json};
use crate::server::Config;

pub async fn macro_picks(State(config): State<Config>, req: Result<Json<MacroRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check_facts(&req.week) {
        return error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code));
    }
    let players = req.pool.len();
    respond(config, "terminal_macro", players, move || macros::answer(&req).and_then(to_json)).await
}

pub async fn read(State(config): State<Config>, req: Result<Json<ReadRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check_facts(&req.week) {
        return error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code));
    }
    let players = req.pool.len();
    respond(config, "terminal_read", players, move || read::answer(&req).and_then(to_json)).await
}

/// A write's plan. The body is the macro's, with the write to plan as the ask (`ask`: the team's name,
/// the prompt's day, the op, the reader's zone); the answer is the plan and its write, or why the write
/// can't be made (`fantasy::terminal::plans`).
pub async fn write_plan(State(config): State<Config>, req: Result<Json<PlanRequest>, JsonRejection>) -> Response {
    let req = match req {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text(), Some(BAD)),
    };
    if let Err(refused) = check_facts(&req.week) {
        return error(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code));
    }
    let players = req.pool.len();
    respond(config, "terminal_plan", players, move || plans::answer(&req).and_then(to_json)).await
}
