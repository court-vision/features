//! How far a game strays from a player's line, and what follows: his chance of a double-double.
//!
//! The engine's line is what a player is expected to record in a game, not a box score, so whether
//! that game is a double-double is a chance (`tens`). Each of points, rebounds, assists, steals and
//! blocks is spread around its expected count as game logs spread it (`PHI`), and the five share a
//! common factor (a game he plays more, or the team plays faster, lifts all of them), at correlation
//! `TENS_CORRELATION`. The chance of two of them at 10 or more is the double-double, of three the
//! triple-double. Checked on 1,909 games of 40 rotation players (each priced at his own average over
//! those games): 644 double-doubles expected against 646 played, 67 triple-doubles against 67; with
//! the five counted as independent, 625 and 45.

use engine::model::{Line, AST, BLK, PTS, REB, STL};
use sport::normal::phi;

/// Per-game variance over mean on 2025-26 game logs (counting), and variance per attempt of makes
/// beyond a cohort-average shooter (shooting).
pub const PHI: [(&str, f64); 10] = [
    ("pts", 3.20),
    ("reb", 1.40),
    ("ast", 1.28),
    ("stl", 1.06),
    ("blk", 1.09),
    ("tov", 1.03),
    ("fg3m", 1.18),
    ("fg_pct", 0.227),
    ("ft_pct", 0.176),
    ("fg3_pct", 0.230),
];
pub const DEFAULT_PHI_COUNTING: f64 = 1.0;
pub const DEFAULT_PHI_RATE: f64 = 0.23;

/// A counting stat's per-game variance over its mean (`PHI`; 1 for one it doesn't measure): how far a
/// game strays from the line (`tens`).
pub fn counting_phi(key: &str) -> f64 {
    PHI.iter()
        .find(|(k, _)| *k == key)
        .map_or(DEFAULT_PHI_COUNTING, |(_, v)| *v)
}

/// The correlation of points, rebounds, assists, steals and blocks within a game (fitted on the
/// game logs in the module docstring).
pub const TENS_CORRELATION: f64 = 0.35;
/// The count that makes a double: 10, less a half for the spread of a whole number.
const TEN: f64 = 9.5;
/// The five stats a double counts, in the line's order.
const DOUBLES: [(usize, &str); 5] = [
    (PTS, "pts"),
    (REB, "reb"),
    (AST, "ast"),
    (STL, "stl"),
    (BLK, "blk"),
];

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
            let p = if ti.is_infinite() {
                0.0
            } else {
                1.0 - phi((ti - lift * f) / rest)
            };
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
