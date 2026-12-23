//! An NBA game's win chance as it ran (`engine::game_chance`).
//!
//! - `POST /v1/games/chance`: both sides' records before the game (this season's games and summed
//!   margin, last season's) and the game's score snapshots as the backend keeps them (period, clock,
//!   score, status) -> the home side's expected margin and chance before the tip, and its chance at
//!   every snapshot in the request's order (null where an in-play clock can't be read). The Scout game
//!   sheet's margin chart reads it.
//!
//! The work is a formula per snapshot (a game keeps up to about 2,000 on a 5 s night), so it runs on
//! the request's own thread with no permit. The answer carries `ms`. A body the backend never sends
//! (a negative score, a record no real games could add up to) answers 400 `GAME_CHANCE_BAD_REQUEST`,
//! and the sheet shows no chance.

use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::Json;
use engine::game_chance::{answer, check, ChanceAnswer, ChanceRequest};

use crate::answer::{Answer, Refusal, WithMs};

const EVENT: &str = "game_chance";
pub const BAD: &str = "GAME_CHANCE_BAD_REQUEST";

pub async fn game_chance(req: Result<Json<ChanceRequest>, JsonRejection>) -> Answer<WithMs<ChanceAnswer>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    if let Err(why) = check(&req) {
        return Err(Refusal::coded(StatusCode::BAD_REQUEST, &why, Some(BAD)));
    }
    let started = Instant::now();
    let answered = answer(&req);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let unread = answered.chances.iter().filter(|c| c.is_none()).count();
    tracing::info!(event = EVENT, ms, moments = req.moments.len(), unread, expected_margin = answered.expected_margin);
    Ok(Json(WithMs { answer: answered, ms }))
}
