//! Category scores over a pool of stat lines: the stats rankings' z-scores, the category value they
//! make, and that value leaned toward the categories a matchup is close in (step 5c of the "Facts
//! in Python, processing in Rust" plan; the backend's `services/scoring/category_rank.py`,
//! `category_value.py` and the matchup weighting of `services/stream_value.py`, ported).
//!
//! The backend reads the pool (a rolling window's lines, the season's, or last season's) and sends
//! each player's line per game with the categories to score; nothing here reads the engine.
//!
//! - A counting category is z-scored on its per-game value. A rate (FG%, FT%, 3P%) is z-scored on
//!   *impact*, the extra makes per game over a pool-average shooter at the player's own volume:
//!   `(his rate - the pool's rate) * his attempts`, the pool's rate being all makes over all
//!   attempts, never a mean of percentages. A 55% shooter on 20 attempts outranks a 60% shooter
//!   on 2, which is how a percentage category plays head to head.
//! - A z-score is signed so that more is always better (turnovers are turned over), and a pool
//!   with no spread scores everyone 0 on that category. The score is the sum, and the rows come
//!   back ranked by it, equal scores by `tiebreak` (the backend sends fantasy points per game),
//!   then in the order sent.
//! - `value` is the score on a fantasy-points-like scale, what the lineup and streamer math take
//!   for a category league: `max(0, 25 + 5 * score)`, a pool-average player 25.
//! - With a `matchup`, each category is weighed by how close its projected margin is against what
//!   one streamed spot can swing over the games left (two pool standard deviations of the stat
//!   per game): `1 / (1 + (margin / swing)^2)`, 1 at a dead heat, 1/2 at one swing. Those are
//!   the answer's `weights`, each category's own. Inside `matchup_value` they are scaled to sum
//!   to the number of categories, and the player's z-scores are weighed so. With nothing in play
//!   it is the pool average for everyone.
//!
//! Every figure is rounded as the backend's Python rounded it (a value shown to 2 decimals, a rate
//! to 4, a z-score and a score to 3, a value to 1), with the same sums. Pure.

use std::collections::{BTreeMap, BTreeSet};

use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::valuation::{fmean, pvariance, Category, StatLine, LINE_FIELDS};
use crate::{round, Refused};

const BAD: &str = "STATS_BAD_REQUEST";
/// More rows than any pool holds, and more categories than any league scores.
pub const MAX_ROWS: usize = 5_000;
pub const MAX_CATEGORIES: usize = 32;
/// Longer than any category's key: the key is written into every row of the answer, twice.
pub const MAX_KEY_LEN: usize = 32;
/// Larger than any stat, matchup total or count of games. Past it a spread or a swing can run past
/// what a float holds part of the way through and still leave an answer of plain, wrong numbers.
pub const MAX_FIGURE: f64 = 1e9;

const Z_DECIMALS: usize = 3;
const VALUE_DECIMALS: usize = 2;
const RATE_DECIMALS: usize = 4;
/// The category value's scale (`category_value.py`).
const CATEGORY_VALUE_OFFSET: f64 = 25.0;
const CATEGORY_VALUE_SCALE: f64 = 5.0;
const CATEGORY_VALUE_DECIMALS: usize = 1;
/// A pool whose spread is at or below this scores everyone 0 on the category.
const DEGENERATE_SD: f64 = 1e-12;
/// The least a streamed spot is taken to swing a category by.
const MIN_SWING: f64 = 1e-9;
const MARGIN_DECIMALS: usize = 2;
const WEIGHT_DECIMALS: usize = 3;

fn bad(message: impl Into<String>) -> Refused {
    Refused::new(BAD, message)
}

/// One player of the pool: his line per game, and what orders him among equal scores.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "StatsRowIn")]
pub struct RowIn {
    pub id: i64,
    pub line: BTreeMap<String, f64>,
    #[serde(default)]
    pub tiebreak: f64,
}

/// One category's projected totals in the matchup, yours and the opponent's.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct MarginIn {
    pub key: String,
    pub you: f64,
    pub opp: f64,
}

/// The matchup to lean the values toward: every scored category's projected totals, and the
/// games one streamed spot plays over the days left.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "StatsMatchupIn")]
pub struct MatchupIn {
    pub margins: Vec<MarginIn>,
    pub games: f64,
}

/// A pool of stat lines to score by category.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct StatsRequest {
    pub categories: Vec<Category>,
    pub rows: Vec<RowIn>,
    #[serde(default)]
    pub matchup: Option<MatchupIn>,
}

/// One player scored. `values` are what the desk shows beside the z-scores: a counting stat per
/// game, a rate as a fraction (None with no attempts).
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "StatsRow")]
pub struct RowOut {
    pub id: i64,
    pub values: BTreeMap<String, Option<f64>>,
    pub z: BTreeMap<String, f64>,
    pub score: f64,
    pub value: f64,
    pub matchup_value: Option<f64>,
}

/// One category's place in the matchup: the margin (positive when you lead) and its weight.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "CategoryWeight")]
pub struct WeightOut {
    pub key: String,
    pub margin: f64,
    pub weight: f64,
}

/// The pool scored by category.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StatsAnswer {
    /// Best first.
    pub rows: Vec<RowOut>,
    /// In the categories' order; None without a matchup.
    pub weights: Option<Vec<WeightOut>>,
}

/// Python's `round(x, digits) or 0.0`: a figure never reads as negative zero.
fn clean(x: f64, digits: usize) -> f64 {
    let r = round(x, digits);
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// The score on the fantasy-points-like scale, never below zero (`category_value`).
pub fn category_value(z_sum: f64) -> f64 {
    pyfloat::max(0.0, round(CATEGORY_VALUE_OFFSET + CATEGORY_VALUE_SCALE * z_sum, CATEGORY_VALUE_DECIMALS))
}

/// Population z-scores (`category_rank._z_scores`): about the exact mean, and all 0 for a pool
/// with no spread.
fn z_scores(xs: &[f64]) -> Vec<f64> {
    if xs.is_empty() {
        return vec![];
    }
    let mean = fmean(xs);
    let sd = pvariance(xs, mean).sqrt();
    if sd <= DEGENERATE_SD {
        return vec![0.0; xs.len()];
    }
    xs.iter().map(|x| (x - mean) / sd).collect()
}

fn check(req: &StatsRequest) -> Result<(), Refused> {
    if req.rows.len() > MAX_ROWS {
        return Err(bad("more rows than a pool holds"));
    }
    if req.categories.len() > MAX_CATEGORIES {
        return Err(bad("more categories than a league scores"));
    }
    let mut seen = BTreeSet::new();
    for c in &req.categories {
        if c.key.len() > MAX_KEY_LEN {
            return Err(bad("a category's key is longer than any category's"));
        }
        let parts: Vec<&str> = match (&c.numerator, &c.denominator) {
            (Some(n), Some(d)) => vec![n, d],
            (None, None) => vec![&c.key],
            _ => return Err(bad(format!("{:?} needs both makes and attempts", c.key))),
        };
        if let Some(part) = parts.iter().find(|k| !LINE_FIELDS.contains(*k)) {
            return Err(bad(format!("no stat line carries {part:?} ({:?})", c.key)));
        }
        if !seen.insert(c.key.as_str()) {
            return Err(bad(format!("{:?} is named twice", c.key)));
        }
    }
    let fits = |x: f64| x.is_finite() && x.abs() <= MAX_FIGURE;
    let mut ids = BTreeSet::new();
    for row in &req.rows {
        if !ids.insert(row.id) {
            return Err(bad(format!("player {} is in the pool twice", row.id)));
        }
        if !fits(row.tiebreak) || row.line.values().any(|x| !fits(*x)) {
            return Err(bad(format!("player {} has a figure that is not a number, or larger than any stat", row.id)));
        }
        // a stat under another name would be dropped and score as zero
        if let Some(stat) = row.line.keys().find(|k| !LINE_FIELDS.contains(&k.as_str())) {
            return Err(bad(format!("no stat line carries {stat:?} (player {})", row.id)));
        }
    }
    if let Some(m) = &req.matchup {
        if !fits(m.games) || m.games < 0.0 {
            return Err(bad("the games a spot plays must be a number from zero to a count of games"));
        }
        if req.categories.iter().any(Category::is_rate) {
            return Err(bad("a matchup weighs counting categories only"));
        }
        let mut named = BTreeSet::new();
        for margin in &m.margins {
            if !fits(margin.you) || !fits(margin.opp) {
                return Err(bad(format!(
                    "the matchup's {:?} totals must be numbers, no larger than any total",
                    margin.key
                )));
            }
            if !named.insert(margin.key.as_str()) {
                return Err(bad(format!("the matchup names {:?} twice", margin.key)));
            }
        }
        if named != seen {
            return Err(bad("the matchup must carry every scored category, and no other"));
        }
    }
    Ok(())
}

/// What one streamed spot can swing a category by over `games` (`stream_value.swing`).
fn swing(pool_sd: f64, games: f64) -> f64 {
    pyfloat::max(2.0 * pool_sd * games, MIN_SWING)
}

/// 1 at a dead heat, falling as the margin grows against the swing (`stream_value.category_weight`).
fn category_weight(margin: f64, swing: f64) -> f64 {
    1.0 / (1.0 + pyfloat::pow(margin / pyfloat::max(swing, MIN_SWING), 2.0))
}

/// Each category's weight in the matchup, in the categories' order (`matchup_weights` over
/// `pool_stds`): a pool of one has no spread.
fn matchup_weights(req: &StatsRequest, matchup: &MatchupIn, lines: &[StatLine]) -> Vec<(String, f64, f64)> {
    req.categories
        .iter()
        .map(|c| {
            let m = matchup.margins.iter().find(|m| m.key == c.key).expect("checked: every category has a margin");
            let margin = if c.higher_is_better { m.you - m.opp } else { m.opp - m.you };
            let xs: Vec<f64> = lines.iter().map(|l| l.get(&c.key)).collect();
            let sd = if xs.len() > 1 { pvariance(&xs, fmean(&xs)).sqrt() } else { 0.0 };
            (c.key.clone(), margin, category_weight(margin, swing(sd, matchup.games)))
        })
        .collect()
}

/// The category value with the z-scores weighed by `weights`, scaled to sum to the number of
/// categories; the pool average when nothing is in play (`weighted_category_value`).
fn weighted_value(z: &BTreeMap<String, f64>, weights: &[(String, f64, f64)]) -> f64 {
    let total = pyfloat::sum(weights.iter().map(|(_, _, w)| *w));
    if weights.is_empty() || total <= 0.0 {
        return category_value(0.0);
    }
    let scale = weights.len() as f64 / total;
    category_value(pyfloat::sum(weights.iter().map(|(key, _, w)| w * z.get(key).copied().unwrap_or(0.0))) * scale)
}

/// Every row scored on each category and ranked (see the module docstring).
pub fn scores(req: &StatsRequest) -> Result<StatsAnswer, Refused> {
    check(req)?;
    let lines: Vec<StatLine> = req.rows.iter().map(|r| StatLine::from_map(&r.line)).collect();
    let n = lines.len();
    let mut values: Vec<BTreeMap<String, Option<f64>>> = vec![BTreeMap::new(); n];
    let mut z: Vec<BTreeMap<String, f64>> = vec![BTreeMap::new(); n];
    let mut raw = vec![0.0f64; n];

    if n > 0 {
        for c in &req.categories {
            let mut inputs: Vec<f64> = Vec::with_capacity(n);
            if let (Some(numerator), Some(denominator)) = (&c.numerator, &c.denominator) {
                let makes: Vec<f64> = lines.iter().map(|l| l.get(numerator)).collect();
                let attempts: Vec<f64> = lines.iter().map(|l| l.get(denominator)).collect();
                let total = pyfloat::sum(attempts.iter().copied());
                let pool_rate = if total > 0.0 { pyfloat::sum(makes.iter().copied()) / total } else { 0.0 };
                for (i, (m, a)) in makes.iter().zip(&attempts).enumerate() {
                    if *a > 0.0 {
                        let rate = m / a;
                        values[i].insert(c.key.clone(), Some(clean(rate, RATE_DECIMALS)));
                        inputs.push((rate - pool_rate) * a);
                    } else {
                        values[i].insert(c.key.clone(), None);
                        inputs.push(0.0);
                    }
                }
            } else {
                for (i, line) in lines.iter().enumerate() {
                    let value = line.get(&c.key);
                    values[i].insert(c.key.clone(), Some(clean(value, VALUE_DECIMALS)));
                    inputs.push(value);
                }
            }
            let sign = if c.higher_is_better { 1.0 } else { -1.0 };
            for (i, score) in z_scores(&inputs).into_iter().enumerate() {
                let signed = sign * score;
                z[i].insert(c.key.clone(), clean(signed, Z_DECIMALS));
                raw[i] += signed;
            }
        }
    }

    let weights = req.matchup.as_ref().map(|m| matchup_weights(req, m, &lines));

    // best first: by the unrounded score, then the tiebreak, then as sent (a stable sort)
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        raw[b]
            .partial_cmp(&raw[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(req.rows[b].tiebreak.partial_cmp(&req.rows[a].tiebreak).unwrap_or(std::cmp::Ordering::Equal))
    });

    let rows = order
        .into_iter()
        .map(|i| {
            let score = clean(raw[i], Z_DECIMALS);
            RowOut {
                id: req.rows[i].id,
                values: std::mem::take(&mut values[i]),
                matchup_value: weights.as_ref().map(|w| weighted_value(&z[i], w)),
                z: std::mem::take(&mut z[i]),
                score,
                value: category_value(score),
            }
        })
        .collect();

    let weights = weights.map(|w| {
        w.into_iter()
            .map(|(key, margin, weight)| WeightOut {
                key,
                margin: round(margin, MARGIN_DECIMALS),
                weight: round(weight, WEIGHT_DECIMALS),
            })
            .collect()
    });
    let answer = StatsAnswer { rows, weights };
    if !all_finite(&answer) {
        return Err(bad("the pool's figures are too large to score"));
    }
    Ok(answer)
}

/// Whether every figure of the answer is a number. `check` keeps every figure sent small enough
/// that no sum, spread or swing runs past what a float holds; what is left is a rate over next to
/// no attempts, and a score worked out from that would be no score.
fn all_finite(answer: &StatsAnswer) -> bool {
    let rows = answer.rows.iter().all(|r| {
        r.values.values().flatten().all(|x| x.is_finite())
            && r.z.values().all(|x| x.is_finite())
            && r.score.is_finite()
            && r.value.is_finite()
            && r.matchup_value.is_none_or(f64::is_finite)
    });
    rows && answer.weights.iter().flatten().all(|w| w.margin.is_finite() && w.weight.is_finite())
}
