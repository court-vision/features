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
use axum::Json;
use fantasy::terminal::macros::{self, MacroAnswer, MacroRequest};
use fantasy::terminal::plans::{self, PlanAnswer, PlanRequest};
use fantasy::terminal::read::{self, ReadAnswer, ReadRequest};
use fantasy::week::{check_facts, BAD};

use crate::answer::{Answer, Refusal, WithMs};
use crate::board_routes::respond;
use crate::server::Config;
use crate::sources::Model;

/// Who one of the terminal's macros names on a team's week as ESPN holds it, each with a note, or why it
/// names nobody.
pub async fn macro_picks(
    State(config): State<Config>,
    req: Result<Json<MacroRequest>, JsonRejection>,
) -> Answer<WithMs<MacroAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(refused) = check_facts(&req.week) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)));
    }
    let players = req.pool.len();
    respond(config, "terminal_macro", players, move || macros::answer(&req)).await
}

/// One of the reads it takes to manage a team day to day: the matchup spot against spot, the free agents
/// and what each adds, the roster, the night's games and the pickups.
pub async fn read(
    State(config): State<Config>,
    req: Result<Json<ReadRequest>, JsonRejection>,
) -> Answer<WithMs<ReadAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(refused) = check_facts(&req.week) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)));
    }
    let players = req.pool.len();
    let model = Model::newest(&config, req.week.sport()).ok();
    respond(config, "terminal_read", players, move || {
        let source = model.as_ref().map(Model::source);
        read::answer(&req, source.as_deref())
    })
    .await
}

/// What a write would do on a team's week as ESPN holds it, and the write that makes it; or why it
/// can't be made.
pub async fn write_plan(
    State(config): State<Config>,
    req: Result<Json<PlanRequest>, JsonRejection>,
) -> Answer<WithMs<PlanAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(refused) = check_facts(&req.week) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &refused.message, Some(&refused.code)));
    }
    let players = req.pool.len();
    respond(config, "terminal_plan", players, move || plans::answer(&req)).await
}
