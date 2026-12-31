//! The fitted numbers: the file this build carries, which `src/bin/fit.rs` writes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sport::linear::Linear;

use crate::history::Job;

const BUNDLED: &str = include_str!("../coefficients/baseball.json");

/// Where a stat starts before his own record is laid on it: `at`, plus `by` for each one ESPN projects and `own` for each
/// one he has long been doing (`model::long`). It counts as much as `hold` chances (or games) of his own.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub hold: f64,
    pub at: f64,
    pub by: f64,
    pub own: f64,
}

/// How a stat follows from ESPN's projection and his own record.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blend {
    /// Which of `history::LIVES` his record fades by.
    pub life: usize,
    pub espn: Start,
    /// For one ESPN doesn't project.
    pub alone: Start,
    /// In place of `espn` until his team has played `model::OPENING` games. Everybody's record is old then; later in a
    /// season, one with no recent games has mostly been sitting. For what belongs to a game, which fades fast, and no other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening: Option<Start>,
}

/// By stat key.
pub type Blends = BTreeMap<String, Blend>;

/// The chance he plays, or comes in from the bullpen (`chance::facts`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playing {
    /// For one who hasn't played this season (`chance::fresh_facts`): before his team's first game and after it, then by
    /// how far ahead the game is (`chance::AHEAD`).
    pub fresh: [Vec<Linear>; 2],
    /// By how far ahead, then by how many games he has missed (`chance::missed`).
    pub seen: Vec<Vec<Linear>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chances {
    pub hit: Playing,
    pub relieve: Playing,
    /// For one who hasn't started this season, as `Playing::fresh`.
    pub first_start: [Vec<Linear>; 2],
    /// The chance that he starts a game when he hasn't since his last start, by how long ago that was
    /// (`chance::turn`), over `chance::turn_facts`.
    pub next_start: Vec<Linear>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coefficients {
    pub version: String,
    /// The seasons it was fitted on.
    pub seasons: Vec<i16>,
    /// What a time at bat (`hit`) or a batter faced (`pitch`) comes to, as so many times the league's.
    pub per_chance: [Blends; 2],
    /// How much a game is, by `Job`: its times at bat or batters, and what belongs to the game itself, a win or a save.
    pub per_game: [Blends; 3],
    pub chances: Chances,
    /// How the fit did on seasons it hadn't seen. No price reads it.
    pub backtest: Value,
}

impl Coefficients {
    pub fn per_game(&self, job: Job) -> &Blends {
        &self.per_game[job as usize]
    }
}

/// The ones this build carries.
pub fn bundled() -> Result<Coefficients, String> {
    serde_json::from_str(BUNDLED).map_err(|e| format!("baseball's coefficients: {e}"))
}
