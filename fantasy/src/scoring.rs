//! A league's scoring as one figure per game the engine's line can price ("Facts in Python,
//! processing in Rust", step 7b): the points of a points league, double-doubles and triple-doubles
//! included, and the category value of a category league.
//!
//! **Double-doubles.** The engine's line is what a player is expected to score in a game, not a
//! box score, so whether that game is a double-double is a chance (`tens`). Each of points,
//! rebounds, assists, steals and blocks is spread around its expected count as game logs spread it
//! (the variance over the mean that `valuation` measured on 2025-26 game logs), and the five share a
//! common factor (a game he plays more, or the team plays faster, lifts all of them), at
//! correlation `TENS_CORRELATION`. The chance of two of them at 10 or more is the double-double,
//! of three the triple-double. Checked on 1,909 games of 40 rotation players (each priced at his
//! own average over those games): 644 double-doubles expected against 646 played, 67 triple-doubles
//! against 67; with the five counted as independent, 625 and 45.
//!
//! **Category value.** The backend's `services/scoring/category_value.py` on the engine's lines: a
//! line's summed per-game z-score over the league's categories, `max(0, 25 + 5 x z_sum)`, so a
//! pool-average player is worth about 25 a game, like a points player, and every desk that orders
//! by points orders a category league by it. The pool is every player the engine projects, at his
//! line per game played. A counting category is z-scored on its count; a shooting category on the
//! makes beyond a pool-average shooter on the same attempts (`m - pool_rate x a`), and a
//! double-double or triple-double category on its chance. Every part is a weight on the line except
//! the chances, so the value is `Weights` with an `offset`: the same pricer as points.
//!
//! A category the engine's line can't make (offensive rebounds, fouls, minutes, games) is left
//! out, as the backend's category value leaves out what its stored lines can't rank.

use std::collections::BTreeMap;

use engine::model::{Line, AST, BLK, LINE_KEYS, PTS, REB, STL};

use crate::odds::erf;
use crate::price::{Source, Weights};
use crate::valuation::{counting_phi, Category};
use crate::Refused;

/// The stats only a game can say, priced as chances from the line (`tens`).
pub const GAME_ONLY: [&str; 2] = ["dd", "td"];

/// The correlation of points, rebounds, assists, steals and blocks within a game (fitted on the
/// game logs in the module docstring).
pub const TENS_CORRELATION: f64 = 0.35;
/// The count that makes a double: 10, less a half for the spread of a whole number.
const TEN: f64 = 9.5;
/// The five stats a double counts, in the line's order.
const DOUBLES: [(usize, &str); 5] = [(PTS, "pts"), (REB, "reb"), (AST, "ast"), (STL, "stl"), (BLK, "blk")];

/// Gauss-Hermite nodes and weights (probabilists', 16 points, the weights summing to 1): the common
/// factor's standard normal, integrated.
const NODES: [f64; 16] = [
    -6.630878198393129,
    -5.472225705949343,
    -4.492955302520011,
    -3.6008736241715487,
    -2.7602450476307014,
    -1.9519803457163334,
    -1.1638291005549648,
    -0.3867606045005574,
    0.3867606045005574,
    1.1638291005549648,
    1.9519803457163334,
    2.7602450476307014,
    3.6008736241715487,
    4.492955302520011,
    5.472225705949343,
    6.630878198393129,
];
const NODE_WEIGHTS: [f64; 16] = [
    1.4978147231618412e-10,
    1.309473216286817e-07,
    1.530003216248732e-05,
    0.0005259849265739087,
    0.007266937601184749,
    0.04728475235401406,
    0.1583383727509497,
    0.286568521238012,
    0.286568521238012,
    0.1583383727509497,
    0.04728475235401406,
    0.007266937601184749,
    0.0005259849265739087,
    1.530003216248732e-05,
    1.309473216286817e-07,
    1.4978147231618412e-10,
];

/// The category value's scale (`category_value.py`).
pub const CATEGORY_VALUE_OFFSET: f64 = 25.0;
pub const CATEGORY_VALUE_SCALE: f64 = 5.0;
/// A pool whose spread is below this scores everyone 0 on that category (`category_rank._z_scores`).
pub(crate) const DEGENERATE_SD: f64 = 1e-12;

pub(crate) fn phi_normal(z: f64) -> f64 {
    0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2))
}

/// The chance a game on this line is a double-double, and a triple-double (see the module
/// docstring). 0 on a line with no counts.
pub fn tens(line: &Line) -> (f64, f64) {
    // each stat's distance to 10 in its own spreads; a stat he never records never reaches it
    let mut t = [f64::INFINITY; 5];
    for (k, (i, key)) in DOUBLES.iter().enumerate() {
        let mean = line[*i];
        if mean.is_finite() && mean > 0.0 {
            t[k] = (TEN - mean) / (counting_phi(key) * mean).sqrt();
        }
    }
    if t.iter().all(|x| x.is_infinite()) {
        return (0.0, 0.0);
    }
    let lift = TENS_CORRELATION.sqrt();
    let rest = (1.0 - TENS_CORRELATION).sqrt();
    let (mut dd, mut td) = (0.0, 0.0);
    for (f, w) in NODES.iter().zip(NODE_WEIGHTS.iter()) {
        // given the common factor the five are independent: how many reach 10
        let mut reach = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        for &ti in &t {
            let p = if ti.is_infinite() { 0.0 } else { 1.0 - phi_normal((ti - lift * f) / rest) };
            for n in (0..5).rev() {
                reach[n + 1] += reach[n] * p;
                reach[n] *= 1.0 - p;
            }
        }
        dd += w * (reach[2] + reach[3] + reach[4] + reach[5]);
        td += w * (reach[3] + reach[4] + reach[5]);
    }
    (dd.clamp(0.0, 1.0), td.clamp(0.0, 1.0))
}

/// How a category is made from the engine's line: a count, a chance only a game can say, or makes
/// over attempts. None: the line can't make it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Made {
    Count(usize),
    Double,
    Triple,
    Rate(usize, usize),
}

fn stat(key: &str) -> Option<usize> {
    LINE_KEYS.iter().position(|k| *k == key)
}

fn made(c: &Category) -> Option<Made> {
    match (&c.numerator, &c.denominator) {
        (Some(n), Some(d)) => Some(Made::Rate(stat(n)?, stat(d)?)),
        (None, None) => match c.key.as_str() {
            "dd" => Some(Made::Double),
            "td" => Some(Made::Triple),
            key => stat(key).map(Made::Count),
        },
        _ => None,
    }
}

/// Population mean and standard deviation (`statistics.fmean`, `pstdev`).
fn spread(xs: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    let mean = crate::valuation::fsum(xs.iter().copied()) / n;
    let var = crate::valuation::fsum(xs.iter().map(|x| (x - mean) * (x - mean))) / n;
    (mean, var.max(0.0).sqrt())
}

/// A category league's value as weights on a line (see the module docstring), z-scored over `pool`
/// (each projected player's line per game played). Refused when no category is one the line makes.
pub fn category_weights(categories: &[Category], pool: &[Line], code: &str) -> Result<Weights, Refused> {
    let mut w = Weights { offset: CATEGORY_VALUE_OFFSET, ..Weights::default() };
    let parts: Vec<(Made, f64)> =
        categories.iter().filter_map(|c| made(c).map(|m| (m, if c.higher_is_better { 1.0 } else { -1.0 }))).collect();
    if parts.is_empty() {
        return Err(Refused::new(code, "no category is one the engine's line can make"));
    }
    if pool.is_empty() {
        return Ok(w);
    }
    let chances: Vec<(f64, f64)> = if parts.iter().any(|(m, _)| matches!(m, Made::Double | Made::Triple)) {
        pool.iter().map(tens).collect()
    } else {
        vec![]
    };
    for (m, sign) in parts {
        let xs: Vec<f64> = match m {
            Made::Count(i) => pool.iter().map(|l| l[i]).collect(),
            Made::Double => chances.iter().map(|c| c.0).collect(),
            Made::Triple => chances.iter().map(|c| c.1).collect(),
            Made::Rate(n, d) => {
                let attempts = crate::valuation::fsum(pool.iter().map(|l| l[d]));
                let rate =
                    if attempts > 0.0 { crate::valuation::fsum(pool.iter().map(|l| l[n])) / attempts } else { 0.0 };
                // makes over the pool's rate, the same linear figure the weights price a line at
                let xs: Vec<f64> = pool.iter().map(|l| l[n] - rate * l[d]).collect();
                let (mean, sd) = spread(&xs);
                if sd > DEGENERATE_SD {
                    let k = CATEGORY_VALUE_SCALE * sign / sd;
                    w.line[n] += k;
                    w.line[d] -= k * rate;
                    w.offset -= k * mean;
                }
                continue;
            }
        };
        let (mean, sd) = spread(&xs);
        if sd <= DEGENERATE_SD {
            continue;
        }
        let k = CATEGORY_VALUE_SCALE * sign / sd;
        match m {
            Made::Count(i) => w.line[i] += k,
            Made::Double => w.dd += k,
            Made::Triple => w.td += k,
            Made::Rate(..) => unreachable!("handled above"),
        }
        w.offset -= k * mean;
    }
    Ok(w)
}

/// The figure a night is priced at: a points league's weights, or a category league's value over
/// the engine's pool (`category_weights`). Without an engine (`source` None) a category league's
/// weights are empty: nobody is priced by it, and every player keeps the backend's value.
pub fn weights_for(
    weights: &BTreeMap<String, f64>,
    categories: Option<&[Category]>,
    source: Option<&dyn Source>,
    code: &str,
) -> Result<Weights, Refused> {
    match categories {
        None => Ok(Weights::of(weights)),
        Some(cats) => {
            if !weights.is_empty() {
                return Err(Refused::new(code, "a league scores points or categories, not both"));
            }
            match source {
                Some(s) => category_weights(cats, &s.pool(), code),
                None => category_weights(cats, &[], code),
            }
        }
    }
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

    fn line(pts: f64, reb: f64, ast: f64, stl: f64, blk: f64) -> Line {
        let mut l = [0.0; 12];
        l[PTS] = pts;
        l[REB] = reb;
        l[AST] = ast;
        l[STL] = stl;
        l[BLK] = blk;
        l
    }

    #[test]
    fn tens_reads_a_big_man_and_a_guard() {
        // Wemby's line over the games above: about three games in four a double-double
        let (dd, td) = tens(&line(29.0, 12.3, 3.4, 1.2, 3.1));
        assert!((dd - 0.741).abs() < 0.005, "{dd}");
        assert!(td < 0.01, "{td}");
        // a scoring guard with few rebounds: rarely
        let (dd, _) = tens(&line(27.0, 3.5, 4.5, 1.0, 0.3));
        assert!(dd < 0.05, "{dd}");
        // a triple-double machine
        let (dd, td) = tens(&line(25.1, 12.3, 9.9, 1.5, 0.8));
        assert!(dd > 0.8 && td > 0.35 && td < 0.45, "{dd} {td}");
        assert_eq!(tens(&[0.0; 12]), (0.0, 0.0));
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
        let pool = [line(10.0, 0.0, 0.0, 0.0, 0.0), line(20.0, 0.0, 0.0, 0.0, 0.0), line(30.0, 0.0, 0.0, 0.0, 0.0)];
        let w = category_weights(&[cat("pts")], &pool, "X").unwrap();
        let values: Vec<f64> = pool.iter().map(|l| w.value(l, 0.0)).collect();
        assert!((values[0] - (25.0 - 5.0 * 1.224_744_871)).abs() < 1e-6, "{values:?}");
        assert!((values[1] - 25.0).abs() < 1e-9);
        assert!((values[2] - (25.0 + 5.0 * 1.224_744_871)).abs() < 1e-6);
        // the turnover category counts against: more turnovers, less value
        let mut a = [0.0; 12];
        a[5] = 1.0;
        let mut b = [0.0; 12];
        b[5] = 3.0;
        let w = category_weights(&[cat("tov")], &[a, b], "X").unwrap();
        assert!(w.value(&a, 0.0) > w.value(&b, 0.0));
    }

    #[test]
    fn a_shooting_category_counts_makes_beyond_a_pool_shooter() {
        // FG%: the pool shoots 50%; 10/20 is average, 12/20 is two makes beyond, 1/2 is average
        let mut avg = [0.0; 12];
        avg[6] = 10.0;
        avg[7] = 20.0;
        let mut good = [0.0; 12];
        good[6] = 12.0;
        good[7] = 20.0;
        let mut few = [0.0; 12];
        few[6] = 1.0;
        few[7] = 2.0;
        let mut bad = [0.0; 12];
        bad[6] = 7.0;
        bad[7] = 18.0;
        let pool = [avg, good, few, bad];
        let w = category_weights(&[rate("fg_pct", "fgm", "fga")], &pool, "X").unwrap();
        let v = |l: &Line| w.value(l, 0.0);
        assert!(v(&good) > v(&avg));
        assert!(v(&bad) < v(&few));
        // a 50% shooter is the same whatever his volume
        assert!((v(&avg) - v(&few)).abs() < 1e-9);
    }

    #[test]
    fn a_category_the_line_cannot_make_is_left_out() {
        let pool = [line(10.0, 5.0, 0.0, 0.0, 0.0), line(20.0, 9.0, 0.0, 0.0, 0.0)];
        let with = category_weights(&[cat("pts"), cat("oreb"), cat("pf")], &pool, "X").unwrap();
        let without = category_weights(&[cat("pts")], &pool, "X").unwrap();
        assert_eq!(with, without);
        assert!(category_weights(&[cat("oreb")], &pool, "X").is_err());
        assert!(check_categories(&[Category { numerator: Some("fgm".into()), ..cat("fg_pct") }], "X").is_err());
    }

    #[test]
    fn a_double_double_category_and_a_points_bonus_price_the_chance() {
        let big = line(20.0, 12.0, 2.0, 1.0, 2.0);
        let guard = line(20.0, 3.0, 4.0, 1.0, 0.2);
        let w = category_weights(&[cat("dd")], &[big, guard], "X").unwrap();
        assert!(w.value(&big, 0.0) > w.value(&guard, 0.0));
        // a points league's bonus of 5 a double-double: the big man's game is worth his chance of 5
        let bonus = Weights::of(&[("dd".to_string(), 5.0)].into_iter().collect());
        assert!((bonus.value(&big, 0.0) - 5.0 * tens(&big).0).abs() < 1e-12);
        assert_eq!(Weights::of(&[("pts".to_string(), 1.0)].into_iter().collect()).value(&big, 0.0), 20.0);
    }

    #[test]
    fn a_league_names_points_or_categories() {
        let w: BTreeMap<String, f64> = [("pts".to_string(), 1.0)].into_iter().collect();
        assert!(weights_for(&w, Some(&[cat("pts")]), None, "X").is_err());
        assert_eq!(weights_for(&w, None, None, "X").unwrap(), Weights::of(&w));
        // no engine: nothing is priced by it, but the request still reads
        assert!(weights_for(&BTreeMap::new(), Some(&[cat("pts")]), None, "X").is_ok());
    }

    #[test]
    fn a_category_named_twice_is_refused() {
        assert!(check_categories(&[cat("pts"), cat("reb")], "X").is_ok());
        assert!(check_categories(&[cat("pts"), cat("pts")], "X").is_err());
    }
}
