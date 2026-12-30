//! The fitted numbers: the file this build carries, which `src/bin/fit.rs` writes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::linear::Linear;
use crate::stats::Position;

const BUNDLED: &str = include_str!("../coefficients/football.json");

/// How a stat follows from its chances: a position's average per chance, and the weights on it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Yield {
    /// The position's average per throw, carry or target.
    pub rate: f64,
    /// Over `model::yields`' numbers.
    pub line: Linear,
    /// How much of ESPN's projection of it is taken, where there is one: 0 none, 1 all of it.
    pub espn: f64,
}

/// One position of the offense.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// The share of the team's throws, carries and targets by a player's place on the depth chart, first to
    /// sixth or lower.
    pub usual: [[f64; RANKS]; 3],
    /// The share he gets this week, over `model::share_facts`' numbers; none where the position gets none.
    pub shares: [Option<Linear>; 3],
    /// By stat key.
    pub yields: BTreeMap<String, Yield>,
}

pub const RANKS: usize = 6;

/// The kicker, over `model::kicker_facts`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kicking {
    /// The average of a game, by stat key: where a new kicker starts.
    pub usual: BTreeMap<String, f64>,
    pub lines: BTreeMap<String, Linear>,
}

/// A defense, over `model::defense_facts`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defending {
    pub lines: BTreeMap<String, Linear>,
    /// How far the points and the yards allowed land from what is expected (standard deviations).
    pub points_off: f64,
    pub yards_off: f64,
}

/// The chance he plays (`chance`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chances {
    /// Questionable: by how he practiced (in full, in part, not at all), then with nothing said of it.
    pub questionable: [f64; 4],
    pub doubtful: f64,
    /// Nothing said of him: by the games he has missed (`chance::MISSED`) and how much of a part he has in the
    /// offense (`chance::part`).
    pub unsaid: Vec<[f64; 4]>,
    /// A quarterback named to start, with nothing said of him, and one who isn't.
    pub starts: f64,
    pub relief: f64,
    /// By how he stands today (`chance::Standing`, `chance::STARTS_AGAIN`), the share who play the team's next game, the
    /// one after it, ...
    pub ahead: BTreeMap<String, Vec<f64>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coefficients {
    pub version: String,
    /// The seasons it was fitted on, first and last.
    pub seasons: [i16; 2],
    /// The points a team is expected to score when no betting line says it: over its own offense, what the
    /// opponent lets one score, and whether it is home.
    pub implied: Linear,
    /// What a team does in a game, in `history`'s order, over `model::team_facts`; none for what isn't asked.
    pub team: Vec<Option<Linear>>,
    /// By position name.
    pub roles: BTreeMap<String, Role>,
    pub kicking: Kicking,
    pub defending: Defending,
    pub chances: Chances,
    /// The chance of a game of so many yards, by the key a league pays it under (`worth::reaches`).
    pub long_games: BTreeMap<String, [f64; 2]>,
    /// How the fit did on seasons it hadn't seen. No price reads it.
    pub backtest: Value,
}

impl Coefficients {
    pub fn role(&self, position: Position) -> Option<&Role> {
        self.roles.get(position.name())
    }
}

/// The ones this build carries.
pub fn bundled() -> Result<Coefficients, String> {
    serde_json::from_str(BUNDLED).map_err(|e| format!("football's coefficients: {e}"))
}

/// The coefficients to six digits that count: what the file holds.
pub fn rounded(c: &Coefficients) -> Value {
    fn round(v: &mut Value) {
        match v {
            Value::Number(n) => {
                if let Some(x) = n.as_f64().filter(|_| n.is_f64()) {
                    *v = serde_json::json!(format!("{x:.5e}").parse::<f64>().unwrap_or(x));
                }
            }
            Value::Array(all) => all.iter_mut().for_each(round),
            Value::Object(all) => all.values_mut().for_each(round),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(c).expect("it is numbers and names");
    round(&mut v);
    v
}
