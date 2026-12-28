//! What a view reads: one player's season as the public API serves it
//! (`GET /v1/players/stats?player_id=…`, the `data` of its answer), typed by the API's own contract.

use serde::Deserialize;

pub use crate::generated::api::{AvgStats, GameLog, PlayerStats};

/// What the web app or the command line hands a view: the player's stats, and what the stats
/// themselves don't carry (his position, from the player directory).
#[derive(Debug, Clone, Deserialize)]
pub struct ViewInput {
    pub stats: PlayerStats,
    #[serde(default)]
    pub pos: Option<String>,
}

impl GameLog {
    /// `12/20`
    pub fn short_date(&self) -> String {
        let mut parts = self.date.split('-').skip(1);
        match (parts.next(), parts.next()) {
            (Some(m), Some(d)) => format!("{m}/{d}"),
            _ => self.date.clone(),
        }
    }

    /// `@NOP`, `vOKC`, or `—` when the fixture is unknown.
    pub fn matchup(&self) -> String {
        match (&self.opponent, self.home) {
            (Some(o), Some(false)) => format!("@{o}"),
            (Some(o), _) => format!("v{o}"),
            (None, _) => "—".into(),
        }
    }

    /// `W`, `L`, or a blank until the game is final.
    pub fn result(&self) -> &'static str {
        match (self.team_score, self.opp_score) {
            (Some(a), Some(b)) if a > b => "W",
            (Some(a), Some(b)) if a < b => "L",
            _ => " ",
        }
    }
}
