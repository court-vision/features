//! Category fit: what a candidate is worth to this roster, next to what he is worth to any roster
//! (the backend's `services/draft_fit.py`, ported for step 5a of the "Facts in Python, processing
//! in Rust" plan).
//!
//! The board's value is balanced: a player's summed per-category score on the points-like scale.
//! Fit re-weights the same scores by how far this roster trails an average team, category by
//! category, and by which categories the manager has conceded.
//!
//! 1. **Pace**, from real teams wherever there are real teams to read: the mean of what the opposing
//!    seats hold in a category, each scaled to my own pick count. With fewer than three seats that
//!    hold somebody (or before my first pick) it is the estimate instead: the draftable tier, the top
//!    `league size x roster size` players by balanced score, whose mean times my picks is what an
//!    average team would hold.
//! 2. **Need**: `(pace - mine) / spread`, clamped to two either way. The spread is the dispersion
//!    across the opposing teams when they are read, the spread of a k-pick sum over the tier when
//!    they are not.
//! 3. **Weights**: 0 for a punted category, else `1 + 0.25 x need`, so they live in 0.5 to 1.5.
//! 4. **Value**: the balanced sum plus what the weights move it by, on the same scale as the
//!    balanced value. Written as a shift so that a model that weighs nothing returns the balanced
//!    value exactly.
//!
//! Only players the pool can score are counted, on every side of the comparison.

use std::collections::{BTreeMap, BTreeSet};

use engine::pyfloat;
use schemars::JsonSchema;
use serde::Serialize;

use crate::round;
use crate::valuation::{fmean, pvariance};

/// How hard a category's need leans its weight.
pub const FIT_GAIN: f64 = 0.25;
const NEED_CLAMP: f64 = 2.0;
const MIN_TIER: usize = 2;
const SPREAD_EPS: f64 = 1e-9;
/// Draftable roster spots when a room knows neither its rounds nor its slots.
pub const DEFAULT_ROSTER_SIZE: i64 = 13;
/// Opposing seats that must hold somebody before their rosters are worth pacing against.
const MIN_SEATS_FOR_PACE: usize = 3;
const NEED_DECIMALS: usize = 3;
const VALUE_DECIMALS: usize = 3;

/// A player's per-category scores.
pub type Scores = BTreeMap<String, f64>;

/// One category's standing on this roster, and what fit does about it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "CategoryNeed")]
pub struct Need {
    pub key: String,
    pub label: String,
    /// The summed score this roster holds in the category.
    pub mine: f64,
    /// What an average team holds after the same number of picks.
    pub pace: f64,
    #[serde(skip)]
    pub spread: f64,
    /// `(pace - mine) / spread`, clamped: positive is behind pace.
    pub need: f64,
    /// 0 when punted, else `1 + FIT_GAIN x need`.
    pub weight: f64,
    pub punted: bool,
    /// Where this roster stands among the seats, 1 = holds the most; None when they can't be read.
    pub my_rank: Option<usize>,
    pub seats: Option<usize>,
}

/// The weights one room's board is scored with, and what made them.
#[derive(Clone, Debug, PartialEq)]
pub struct FitModel {
    pub needs: Vec<Need>,
    pub picks_counted: usize,
    pub tier_size: usize,
    /// seats | tier
    pub pace_source: &'static str,
    pub seats_drafted: usize,
}

impl FitModel {
    /// The categories that weigh nothing, in the league's order.
    pub fn punts(&self) -> Vec<String> {
        self.needs.iter().filter(|n| n.punted).map(|n| n.key.clone()).collect()
    }

    /// How far this roster's weights move a candidate off his balanced sum: exactly 0 for a model
    /// that weighs nothing.
    pub fn shift(&self, z: Option<&Scores>) -> f64 {
        match z.filter(|z| !z.is_empty()) {
            Some(z) => {
                pyfloat::sum(self.needs.iter().map(|n| (n.weight - 1.0) * z.get(&n.key).copied().unwrap_or(0.0)))
            }
            None => 0.0,
        }
    }

    /// The candidate's balanced sum, re-weighted for this roster.
    pub fn fit_z(&self, balanced: f64, z: Option<&Scores>) -> f64 {
        balanced + self.shift(z)
    }

    /// Per category, how far it moved the candidate off balanced, largest move first.
    pub fn drivers(&self, z: Option<&Scores>) -> Vec<(&Need, f64)> {
        let Some(z) = z.filter(|z| !z.is_empty()) else {
            return Vec::new();
        };
        let mut moved: Vec<(&Need, f64)> = self
            .needs
            .iter()
            .map(|n| (n, (n.weight - 1.0) * z.get(&n.key).copied().unwrap_or(0.0)))
            .filter(|(_, shift)| shift.abs() > SPREAD_EPS)
            .collect();
        moved.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        moved
    }
}

/// The punts a league can take: lower-cased, deduped, in the order given, the unknown ones left out.
pub fn normalize_punts(punts: &[String], allowed: &[&str]) -> Vec<String> {
    let permitted: BTreeSet<String> = allowed.iter().map(|k| k.trim().to_lowercase()).collect();
    let mut kept: Vec<String> = Vec::new();
    for raw in punts {
        let key = raw.trim().to_lowercase();
        if !key.is_empty() && permitted.contains(&key) && !kept.contains(&key) {
            kept.push(key);
        }
    }
    kept
}

/// How many players a whole league drafts: the pool fit paces against. Zero when the room doesn't
/// know its own size.
pub fn draftable_tier_size(league_size: Option<i64>, roster_size: Option<i64>) -> usize {
    match league_size {
        Some(teams) if teams >= 1 => {
            let spots = roster_size.filter(|n| *n != 0).unwrap_or(DEFAULT_ROSTER_SIZE);
            teams.saturating_mul(spots).max(0) as usize
        }
        _ => 0,
    }
}

fn pstdev(values: &[f64], mean: f64) -> f64 {
    pvariance(values, mean).sqrt()
}

/// Weights for one roster, from the pool and the teams it drafts against.
///
/// `ranked` is every player of the pool with his per-category scores, in balanced order (best
/// first). `categories` are `(key, label)`. `opponents` is one list of player ids per opposing seat.
pub fn build_fit_model(
    ranked: &[(i64, Option<&Scores>)],
    mine: &BTreeSet<i64>,
    categories: &[(String, String)],
    tier_size: usize,
    punts: &[String],
    opponents: &[Vec<i64>],
) -> FitModel {
    let keys: Vec<&str> = categories.iter().map(|(k, _)| k.as_str()).collect();
    let punted = normalize_punts(punts, &keys);
    let by_id: BTreeMap<i64, &Scores> =
        ranked.iter().filter_map(|(id, z)| z.filter(|z| !z.is_empty()).map(|z| (*id, z))).collect();
    let tier = &ranked[..tier_size.min(ranked.len())];
    let owned: Vec<&Scores> = mine.iter().filter_map(|id| by_id.get(id).copied()).collect();
    let picks = owned.len();

    // one entry per opposing seat that holds somebody the pool can score
    let seats: Vec<Vec<&Scores>> = opponents
        .iter()
        .map(|roster| roster.iter().filter_map(|id| by_id.get(id).copied()).collect::<Vec<_>>())
        .filter(|scored| !scored.is_empty())
        .collect();
    // with nobody drafted there is nothing to be behind, whatever the seats hold
    let use_seats = seats.len() >= MIN_SEATS_FOR_PACE && picks > 0;
    let at = |z: &Scores, key: &str| z.get(key).copied().unwrap_or(0.0);

    let mut needs = Vec::with_capacity(categories.len());
    for (key, label) in categories {
        let mine_sum = pyfloat::sum(owned.iter().map(|z| at(z, key)));
        let held: Vec<f64> = seats.iter().map(|seat| pyfloat::sum(seat.iter().map(|z| at(z, key)))).collect();

        // the estimate, always worked out: the pace with no seats to read, and the yardstick when
        // the seats agree too closely to be one
        let column: Vec<f64> = tier.iter().map(|(_, z)| z.map_or(0.0, |z| at(z, key))).collect();
        let mean = if column.is_empty() { 0.0 } else { fmean(&column) };
        let stdev = if column.len() >= MIN_TIER { pstdev(&column, mean) } else { 0.0 };
        let tier_pace = mean * picks as f64;
        let tier_spread = stdev * (picks.max(1) as f64).sqrt();

        let (pace, spread) = if use_seats {
            // each seat scaled to my pick count: a team a pick ahead in the snake holds more of
            // everything, and that is no lead
            let scaled: Vec<f64> =
                held.iter().zip(&seats).map(|(total, seat)| total * (picks as f64 / seat.len() as f64)).collect();
            let pace = fmean(&scaled);
            let observed = if scaled.len() >= MIN_TIER { pstdev(&scaled, pace) } else { 0.0 };
            // opponents in perfect agreement have no dispersion to divide by: keep what they hold
            // as the pace and borrow the pool's spread as the yardstick
            (pace, if observed > SPREAD_EPS { observed } else { tier_spread })
        } else {
            (tier_pace, tier_spread)
        };

        let need = if spread > SPREAD_EPS {
            pyfloat::max(-NEED_CLAMP, pyfloat::min(NEED_CLAMP, (pace - mine_sum) / spread))
        } else {
            0.0
        };
        let is_punted = punted.iter().any(|p| p == key);
        needs.push(Need {
            key: key.clone(),
            label: label.clone(),
            mine: round(mine_sum, VALUE_DECIMALS),
            pace: round(pace, VALUE_DECIMALS),
            spread: round(spread, VALUE_DECIMALS),
            need: round(need, NEED_DECIMALS),
            weight: if is_punted { 0.0 } else { round(1.0 + FIT_GAIN * need, NEED_DECIMALS) },
            punted: is_punted,
            // unscaled: what is on the rosters right now; ties share the better rank
            my_rank: (!held.is_empty()).then(|| 1 + held.iter().filter(|total| **total > mine_sum).count()),
            seats: (!held.is_empty()).then(|| held.len() + 1),
        });
    }
    FitModel {
        needs,
        picks_counted: picks,
        tier_size: tier.len(),
        pace_source: if use_seats { "seats" } else { "tier" },
        seats_drafted: seats.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(pairs: &[(&str, f64)]) -> Scores {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn cats() -> Vec<(String, String)> {
        vec![("pts".into(), "PTS".into()), ("blk".into(), "BLK".into())]
    }

    #[test]
    fn an_undrafted_unpunted_room_weighs_nothing() {
        let pool = [z(&[("pts", 1.0), ("blk", -1.0)]), z(&[("pts", -1.0), ("blk", 1.0)])];
        let ranked: Vec<(i64, Option<&Scores>)> =
            pool.iter().enumerate().map(|(i, s)| (i as i64 + 1, Some(s))).collect();
        let fit = build_fit_model(&ranked, &BTreeSet::new(), &cats(), 2, &[], &[]);
        assert!(fit.needs.iter().all(|n| n.need == 0.0 && n.weight == 1.0 && !n.punted));
        assert_eq!(fit.shift(Some(&pool[0])), 0.0);
        assert_eq!(fit.fit_z(0.3, Some(&pool[0])), 0.3);
        assert_eq!(fit.pace_source, "tier");
        assert!(fit.drivers(Some(&pool[0])).is_empty());
    }

    #[test]
    fn a_punt_weighs_zero_and_a_hole_leans_the_weight() {
        let pool = [
            z(&[("pts", 2.0), ("blk", 0.0)]),
            z(&[("pts", 1.0), ("blk", 1.0)]),
            z(&[("pts", 0.0), ("blk", 2.0)]),
            z(&[("pts", -1.0), ("blk", -1.0)]),
        ];
        let ranked: Vec<(i64, Option<&Scores>)> =
            pool.iter().enumerate().map(|(i, s)| (i as i64 + 1, Some(s))).collect();
        let mine = BTreeSet::from([1]);
        let fit = build_fit_model(&ranked, &mine, &cats(), 4, &["BLK ".to_string(), "nope".to_string()], &[]);
        assert_eq!(fit.punts(), vec!["blk".to_string()]);
        let pts = &fit.needs[0];
        // ahead of the tier's pace in points: a weight under one
        assert!(pts.need < 0.0 && pts.weight < 1.0 && pts.weight >= 0.5);
        assert_eq!(fit.needs[1].weight, 0.0);
        // the punted category's own score leaves the sum
        let moved = fit.shift(Some(&pool[2]));
        assert!((moved - (-2.0)).abs() < 1e-12, "{moved}");
        assert_eq!(fit.drivers(Some(&pool[2]))[0].0.key, "blk");
    }

    #[test]
    fn three_seats_set_the_pace() {
        let pool: Vec<Scores> = (0..8).map(|i| z(&[("pts", 4.0 - i as f64), ("blk", i as f64 - 4.0)])).collect();
        let ranked: Vec<(i64, Option<&Scores>)> =
            pool.iter().enumerate().map(|(i, s)| (i as i64 + 1, Some(s))).collect();
        let mine = BTreeSet::from([8]);
        let seats = vec![vec![1, 2], vec![3], vec![4], vec![99]];
        let fit = build_fit_model(&ranked, &mine, &cats(), 8, &[], &seats);
        assert_eq!(fit.pace_source, "seats");
        assert_eq!(fit.seats_drafted, 3);
        let pts = &fit.needs[0];
        // seat one holds 4 + 3 over two picks, scaled to my one: 3.5; the others 2 and 1
        assert_eq!(pts.pace, round((3.5 + 2.0 + 1.0) / 3.0, 3));
        assert_eq!(pts.my_rank, Some(4));
        assert_eq!(pts.seats, Some(4));
        assert_eq!(draftable_tier_size(Some(10), None), 130);
        assert_eq!(draftable_tier_size(None, Some(13)), 0);
    }
}
