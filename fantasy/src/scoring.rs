//! A league's scoring as one figure per game its sport can price: the points of a points league, and
//! the category value of a category league ("Facts in Python, processing in Rust", step 7b).
//!
//! **Category value.** The backend's `services/scoring/category_value.py` on the model's lines: a
//! line's summed per-game z-score over the league's categories, `max(0, 25 + 5 x z_sum)`, so a
//! pool-average player is worth about 25 a game, like a points player, and every desk that orders
//! by points orders a category league by it. The pool is every player the sport's model projects, at
//! his line per game played (`Source::pool`). A counting category is z-scored on its count (a
//! double-double's is its chance); a shooting category on the makes beyond a pool-average shooter on
//! the same attempts (`m - pool_rate x a`). Every part is a weight on the line, so the value is a
//! `Scoring` with an `offset`: the same pricer as points.
//!
//! A category the pool's lines don't hold (basketball's have no offensive rebounds, fouls, minutes or
//! games) is left out, as the backend's category value leaves out what its stored lines can't rank.

use std::collections::BTreeMap;

use sport::{PositionWeights, Scoring, Source, Sport, StatLine};

use crate::valuation::{fsum, Category};
use crate::Refused;

/// The category value's scale (`category_value.py`).
pub const CATEGORY_VALUE_OFFSET: f64 = 25.0;
pub const CATEGORY_VALUE_SCALE: f64 = 5.0;
/// A pool whose spread is below this scores everyone 0 on that category (`category_rank._z_scores`).
pub(crate) const DEGENERATE_SD: f64 = 1e-12;

/// How a category is made from a line: a stat it holds, or makes over attempts.
enum Made<'a> {
    Count(&'a str),
    Rate(&'a str, &'a str),
}

/// None: the pool's lines can't make it.
fn made<'a>(c: &'a Category, held: &StatLine) -> Option<Made<'a>> {
    let stat = |key: &'a str| held.contains_key(key).then_some(key);
    match (&c.numerator, &c.denominator) {
        (Some(n), Some(d)) => Some(Made::Rate(stat(n)?, stat(d)?)),
        (None, None) => stat(&c.key).map(Made::Count),
        _ => None,
    }
}

/// Population mean and standard deviation (`statistics.fmean`, `pstdev`).
fn spread(xs: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    let mean = fsum(xs.iter().copied()) / n;
    let var = fsum(xs.iter().map(|x| (x - mean) * (x - mean))) / n;
    (mean, var.max(0.0).sqrt())
}

/// A category league's value as weights on a line (see the module docstring), z-scored over `pool`
/// (each projected player's line per game played). Refused when no category is one the lines hold;
/// over an empty pool nobody is priced, so nothing is weighted.
pub fn category_scoring(categories: &[Category], pool: &[StatLine], code: &str) -> Result<Scoring, Refused> {
    let mut out = Scoring { offset: CATEGORY_VALUE_OFFSET, ..Scoring::default() };
    let Some(held) = pool.first() else { return Ok(out) };
    let parts: Vec<(Made, f64)> = categories
        .iter()
        .filter_map(|c| made(c, held).map(|m| (m, if c.higher_is_better { 1.0 } else { -1.0 })))
        .collect();
    if parts.is_empty() {
        return Err(Refused::new(code, "no category is one the engine's line can make"));
    }
    let of = |key: &str| -> Vec<f64> { pool.iter().map(|l| l.get(key).copied().unwrap_or(0.0)).collect() };
    let mut weigh = |key: &str, k: f64| *out.weights.entry(key.to_string()).or_insert(0.0) += k;
    let mut offset = CATEGORY_VALUE_OFFSET;
    for (m, sign) in parts {
        // makes over the pool's rate, the same linear figure the weights price a line at
        let (xs, rate) = match m {
            Made::Count(key) => (of(key), 0.0),
            Made::Rate(n, d) => {
                let (makes, attempts) = (of(n), of(d));
                let taken = fsum(attempts.iter().copied());
                let rate = if taken > 0.0 { fsum(makes.iter().copied()) / taken } else { 0.0 };
                (makes.iter().zip(&attempts).map(|(m, a)| m - rate * a).collect(), rate)
            }
        };
        let (mean, sd) = spread(&xs);
        if sd <= DEGENERATE_SD {
            continue;
        }
        let k = CATEGORY_VALUE_SCALE * sign / sd;
        match m {
            Made::Count(key) => weigh(key, k),
            Made::Rate(n, d) => {
                weigh(n, k);
                weigh(d, -(k * rate));
            }
        }
        offset -= k * mean;
    }
    out.offset = offset;
    Ok(out)
}

/// What a game is priced at: a points league's weights, or a category league's value over the pool of
/// the sport's model (`category_scoring`). Without a model (`source` None) nobody is priced by it, and
/// every player keeps the backend's value.
pub fn scoring_for(
    sport: Sport,
    weights: &BTreeMap<String, f64>,
    position_weights: &PositionWeights,
    categories: Option<&[Category]>,
    source: Option<&dyn Source>,
    code: &str,
) -> Result<Scoring, Refused> {
    check_positions(sport, position_weights, code)?;
    match categories {
        None => Ok(Scoring { weights: weights.clone(), position_weights: position_weights.clone(), offset: 0.0 }),
        Some(_) if !weights.is_empty() || !position_weights.is_empty() => {
            Err(Refused::new(code, "a league scores points or categories, not both"))
        }
        Some(cats) => category_scoring(cats, &source.map(|s| s.pool()).unwrap_or_default(), code),
    }
}

/// Refuses weights of a position's own where the sport's prices pay every position alike: basketball's.
pub fn check_positions(sport: Sport, position_weights: &PositionWeights, code: &str) -> Result<(), Refused> {
    if sport == Sport::Nba && !position_weights.is_empty() {
        return Err(Refused::new(code, "basketball pays every position alike: leave out position_weights"));
    }
    Ok(())
}

/// Refuses a category the request names in a way no league does: a rate needs both its makes and
/// its attempts, and a league scores each category once.
pub fn check_categories(categories: &[Category], code: &str) -> Result<(), Refused> {
    let mut seen = std::collections::BTreeSet::new();
    for c in categories {
        if c.numerator.is_some() != c.denominator.is_some() {
            return Err(Refused::new(code, format!("{:?} needs both makes and attempts", c.key)));
        }
        if !seen.insert(c.key.as_str()) {
            return Err(Refused::new(code, format!("{:?} is named twice", c.key)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(of: &[(&'static str, f64)]) -> StatLine {
        ["pts", "reb", "tov", "fgm", "fga", "dd"].map(|k| (k, 0.0)).into_iter().chain(of.iter().copied()).collect()
    }

    fn value(s: &Scoring, l: &StatLine) -> f64 {
        l.iter().map(|(k, x)| x * s.weight(k, None)).sum::<f64>() + s.offset
    }

    fn cat(key: &str) -> Category {
        Category { key: key.into(), higher_is_better: key != "tov", numerator: None, denominator: None }
    }

    fn rate(key: &str, n: &str, d: &str) -> Category {
        Category { key: key.into(), higher_is_better: true, numerator: Some(n.into()), denominator: Some(d.into()) }
    }

    #[test]
    fn category_value_is_the_backends_z_sum_on_a_points_scale() {
        // three players: the z-scores of points over the pool are -1.2247, 0, 1.2247
        let pool = [10.0, 20.0, 30.0].map(|pts| line(&[("pts", pts)]));
        let w = category_scoring(&[cat("pts")], &pool, "X").unwrap();
        let values: Vec<f64> = pool.iter().map(|l| value(&w, l)).collect();
        assert!((values[0] - (25.0 - 5.0 * 1.224_744_871)).abs() < 1e-6, "{values:?}");
        assert!((values[1] - 25.0).abs() < 1e-9);
        assert!((values[2] - (25.0 + 5.0 * 1.224_744_871)).abs() < 1e-6);
        // the turnover category counts against: more turnovers, less value
        let (a, b) = (line(&[("tov", 1.0)]), line(&[("tov", 3.0)]));
        let w = category_scoring(&[cat("tov")], &[a.clone(), b.clone()], "X").unwrap();
        assert!(value(&w, &a) > value(&w, &b));
    }

    #[test]
    fn a_shooting_category_counts_makes_beyond_a_pool_shooter() {
        // FG%: the pool shoots 50%; 10/20 is average, 12/20 is two makes beyond, 1/2 is average
        let shot = |m: f64, a: f64| line(&[("fgm", m), ("fga", a)]);
        let (avg, good, few, bad) = (shot(10.0, 20.0), shot(12.0, 20.0), shot(1.0, 2.0), shot(7.0, 18.0));
        let pool = [avg.clone(), good.clone(), few.clone(), bad.clone()];
        let w = category_scoring(&[rate("fg_pct", "fgm", "fga")], &pool, "X").unwrap();
        assert!(value(&w, &good) > value(&w, &avg));
        assert!(value(&w, &bad) < value(&w, &few));
        // a 50% shooter is the same whatever his volume
        assert!((value(&w, &avg) - value(&w, &few)).abs() < 1e-9);
    }

    #[test]
    fn a_category_the_line_cannot_make_is_left_out() {
        let pool = [line(&[("pts", 10.0), ("reb", 5.0)]), line(&[("pts", 20.0), ("reb", 9.0)])];
        let with = category_scoring(&[cat("pts"), cat("oreb"), cat("pf")], &pool, "X").unwrap();
        let without = category_scoring(&[cat("pts")], &pool, "X").unwrap();
        assert_eq!(with, without);
        assert!(category_scoring(&[cat("oreb")], &pool, "X").is_err());
        assert!(check_categories(&[Category { numerator: Some("fgm".into()), ..cat("fg_pct") }], "X").is_err());
    }

    #[test]
    fn a_double_double_category_prices_the_chance() {
        let (big, guard) = (line(&[("dd", 0.7)]), line(&[("dd", 0.05)]));
        let w = category_scoring(&[cat("dd")], &[big.clone(), guard.clone()], "X").unwrap();
        assert!(value(&w, &big) > value(&w, &guard));
    }

    #[test]
    fn a_league_names_points_or_categories() {
        let w: BTreeMap<String, f64> = [("pts".to_string(), 1.0)].into_iter().collect();
        let own = PositionWeights::new();
        assert!(scoring_for(Sport::Nfl, &w, &own, Some(&[cat("pts")]), None, "X").is_err());
        assert_eq!(scoring_for(Sport::Nfl, &w, &own, None, None, "X").unwrap(), Scoring::points(&w));
        // no model: nothing is priced by it, but the request still reads
        assert!(scoring_for(Sport::Nfl, &BTreeMap::new(), &own, Some(&[cat("pts")]), None, "X").is_ok());
    }

    #[test]
    fn a_category_named_twice_is_refused() {
        assert!(check_categories(&[cat("pts"), cat("reb")], "X").is_ok());
        assert!(check_categories(&[cat("pts"), cat("pts")], "X").is_err());
    }
}
