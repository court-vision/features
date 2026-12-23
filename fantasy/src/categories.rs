//! A category matchup's totals, its record and the chance it is won ("Facts in Python, processing
//! in Rust", step 7b): the backend's `CategoryScoring.overlay` and `compare`
//! (`services/scoring/categories.py`) and the category half of `services/matchup_odds.py`, for the
//! what-if (`matchup`), which sums each counting player's games from the engine's lines.
//!
//! - `overlay`: a side's totals so far plus what is still to come. A counting category adds; a rate
//!   is made again from the makes and attempts so far plus those to come, when the read carries them
//!   (left as it stands otherwise, never guessed), to 4 decimals.
//! - `compare`: who leads each category (a rate within 1e-6 is level), and the record.
//! - `chance`: each category is its own race. A counting total still to come spreads by
//!   `DISPERSION` per unit plus `PROJECTION_SD` of itself; a shooting rate by binomial noise on the
//!   attempts still to come, diluted by those already taken. Each race is won, lost or level (two
//!   whole-number totals can tie), and the week is won by winning more categories than are lost, a
//!   level week counting half. The races are counted as independent. Not calibrated against results.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::odds::erf;
use crate::valuation::Category;

/// A side's totals so far, as the matchup read holds them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SideTotals")]
pub struct Base {
    /// Each category's total so far (a rate as a fraction).
    pub totals: BTreeMap<String, f64>,
    /// The makes and attempts behind the rates, when the read carries them.
    #[serde(default)]
    pub raw: Option<BTreeMap<String, f64>>,
}

/// Categories won, lost and level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "CategoryRecord")]
pub struct Record {
    pub wins: i64,
    pub losses: i64,
    pub ties: i64,
}

const RATE_EPS: f64 = 1e-6;
const RATE_DECIMALS: usize = 4;

/// The totals at the matchup's end: `base` with `future` (stat key -> count still to come) laid over.
pub fn overlay(categories: &[Category], base: &Base, future: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
    let mut totals = base.totals.clone();
    let get = |m: &BTreeMap<String, f64>, k: &str| m.get(k).copied().unwrap_or(0.0);
    // each make and attempt behind a rate is laid over once, however many rates share it
    let parts: BTreeSet<&String> = categories
        .iter()
        .filter(|c| c.is_rate())
        .flat_map(|c| c.numerator.iter().chain(c.denominator.iter()))
        .collect();
    let raw: Option<BTreeMap<String, f64>> = base.raw.as_ref().map(|raw| {
        let mut raw = raw.clone();
        for k in parts {
            let v = get(&raw, k) + get(future, k);
            raw.insert(k.clone(), v);
        }
        raw
    });
    for c in categories {
        match (&c.numerator, &c.denominator) {
            (Some(n), Some(d)) => {
                if let Some(raw) = &raw {
                    let (num, den) = (get(raw, n), get(raw, d));
                    totals.insert(c.key.clone(), if den != 0.0 { crate::round(num / den, RATE_DECIMALS) } else { 0.0 });
                }
            }
            _ => {
                let v = get(&totals, &c.key) + get(future, &c.key);
                totals.insert(c.key.clone(), v);
            }
        }
    }
    totals
}

/// Who leads a category: 1 you, -1 the opponent, 0 level (or a side without a total).
pub fn leader(c: &Category, you: Option<f64>, opp: Option<f64>) -> i8 {
    let (Some(y), Some(o)) = (you, opp) else { return 0 };
    let diff = y - o;
    if (c.is_rate() && diff.abs() < RATE_EPS) || diff == 0.0 {
        0
    } else if (diff > 0.0) == c.higher_is_better {
        1
    } else {
        -1
    }
}

/// The record of `you` against `opp` over the categories.
pub fn compare(categories: &[Category], you: &BTreeMap<String, f64>, opp: &BTreeMap<String, f64>) -> Record {
    let mut r = Record::default();
    for c in categories {
        match leader(c, you.get(&c.key).copied(), opp.get(&c.key).copied()) {
            1 => r.wins += 1,
            -1 => r.losses += 1,
            _ => r.ties += 1,
        }
    }
    r
}

// ------------------------------------------------------------------ the chance

/// Variance per unit of a counting category still to come (`matchup_odds.DISPERSION`).
const DISPERSION: [(&str, f64); 16] = [
    ("pts", 4.5),
    ("reb", 2.0),
    ("oreb", 1.6),
    ("dreb", 1.8),
    ("ast", 1.8),
    ("stl", 1.1),
    ("blk", 1.3),
    ("tov", 1.0),
    ("fg3m", 1.3),
    ("fgm", 2.0),
    ("ftm", 2.0),
    ("fga", 1.5),
    ("fta", 2.0),
    ("fg3a", 1.5),
    ("pf", 0.8),
    ("min", 3.0),
];
const DEFAULT_DISPERSION: f64 = 1.5;
/// The projection's own error on what's left, as a share of it.
const PROJECTION_SD: f64 = 0.10;
/// A roster's attempts in a typical week, for a rate whose attempts so far aren't known.
const TYPICAL_ATTEMPTS: [(&str, f64); 3] = [("fg_pct", 420.0), ("ft_pct", 110.0), ("fg3_pct", 150.0)];
/// A roster shoots at many rates, not one: wider than a single binomial.
const RATE_SPREAD: f64 = 1.25;
/// A rate that isn't a proportion of attempts (assists per turnover): its spread over a week.
const OTHER_RATE_SD: f64 = 0.12;

/// One category of a matchup: where both sides stand and where they are projected to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Race {
    pub key: String,
    pub higher_is_better: bool,
    pub is_rate: bool,
    /// (yours, theirs) so far.
    pub now: (f64, f64),
    /// Projected at the matchup's end.
    pub fin: (f64, f64),
    /// A rate's attempts so far, when the read carries them.
    pub attempts: (Option<f64>, Option<f64>),
}

/// The races of a matchup, as the backend's `category_races` reads them: a category without a total
/// so far on both sides is no race.
pub fn races(categories: &[Category], base: &[Base; 2], fin: [&BTreeMap<String, f64>; 2]) -> Vec<Race> {
    let mut out = Vec::new();
    for c in categories {
        let (Some(now_y), Some(now_o)) = (base[0].totals.get(&c.key), base[1].totals.get(&c.key)) else { continue };
        let attempts = |side: usize| match (&c.denominator, &base[side].raw) {
            (Some(d), Some(raw)) if c.is_rate() => raw.get(d).copied(),
            _ => None,
        };
        out.push(Race {
            key: c.key.clone(),
            higher_is_better: c.higher_is_better,
            is_rate: c.is_rate(),
            now: (*now_y, *now_o),
            fin: (fin[0].get(&c.key).copied().unwrap_or(0.0), fin[1].get(&c.key).copied().unwrap_or(0.0)),
            attempts: (attempts(0), attempts(1)),
        });
    }
    out
}

fn phi(z: f64) -> f64 {
    0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2))
}

/// One race's end: (the chance it is won, the chance it ends level).
type Outcome = (f64, f64);

fn outcome(diff: f64, var: f64, higher_is_better: bool, whole: bool) -> Outcome {
    let diff = if higher_is_better { diff } else { -diff };
    if var <= 0.0 {
        return if diff > 0.0 {
            (1.0, 0.0)
        } else if diff < 0.0 {
            (0.0, 0.0)
        } else {
            (0.0, 1.0)
        };
    }
    let sd = var.sqrt();
    if !whole {
        return (phi(diff / sd), 0.0);
    }
    let win = phi((diff - 0.5) / sd);
    (win, (phi((diff + 0.5) / sd) - win).max(0.0))
}

/// How much of a side's week is still to come: the middle of its counting categories' shares still
/// to score; half when no counting category says.
fn share_left(races: &[Race], side: usize) -> f64 {
    let pick = |r: &Race| if side == 0 { (r.now.0, r.fin.0) } else { (r.now.1, r.fin.1) };
    let mut shares: Vec<f64> = races
        .iter()
        .filter(|r| !r.is_rate && pick(r).1 > 0.0)
        .map(|r| {
            let (now, fin) = pick(r);
            ((fin - now) / fin).clamp(0.0, 1.0)
        })
        .collect();
    if shares.is_empty() {
        return 0.5;
    }
    shares.sort_by(f64::total_cmp);
    let mid = shares.len() / 2;
    if shares.len() % 2 == 1 {
        shares[mid]
    } else {
        (shares[mid - 1] + shares[mid]) / 2.0
    }
}

fn race_outcome(r: &Race, left: (f64, f64)) -> Outcome {
    if !r.is_rate {
        let mut finals = [0.0; 2];
        let mut var = 0.0;
        let dispersion = DISPERSION.iter().find(|(k, _)| *k == r.key).map_or(DEFAULT_DISPERSION, |(_, v)| *v);
        for (side, (now, fin)) in [(r.now.0, r.fin.0), (r.now.1, r.fin.1)].into_iter().enumerate() {
            let fin = fin.max(now);
            let to_come = fin - now;
            finals[side] = fin;
            var += dispersion * to_come + (PROJECTION_SD * to_come).powi(2);
        }
        return outcome(finals[0] - finals[1], var, r.higher_is_better, true);
    }
    let mut var = 0.0;
    let typical = TYPICAL_ATTEMPTS.iter().find(|(k, _)| *k == r.key).map(|(_, v)| *v);
    for (fin, share, taken) in [(r.fin.0, left.0, r.attempts.0), (r.fin.1, left.1, r.attempts.1)] {
        let share = share.clamp(0.0, 1.0);
        let Some(typical) = typical else {
            var += (OTHER_RATE_SD * fin.abs()).powi(2) * share;
            continue;
        };
        let rate = fin.clamp(0.0, 1.0);
        // the week's attempts: those taken scaled up by the share left, once enough has been played
        let total = match taken {
            Some(t) if t != 0.0 && share < 0.85 => t / (1.0 - share),
            _ => typical,
        };
        var += RATE_SPREAD * rate * (1.0 - rate) * (total * share) / (total * total);
    }
    let diff = r.fin.0 - r.fin.1;
    if var <= 0.0 && diff.abs() < RATE_EPS {
        return (0.0, 1.0); // settled within the rate tie band: level, as `compare` names it
    }
    outcome(diff, var, r.higher_is_better, false)
}

/// The chance of winning more categories than are lost, a level week counting half.
fn week_chance(outcomes: &[Outcome]) -> Option<f64> {
    if outcomes.is_empty() {
        return None;
    }
    let n = outcomes.len();
    let mut lead = vec![0.0; 2 * n + 1];
    lead[n] = 1.0;
    for &(win, tie) in outcomes {
        let loss = (1.0 - win - tie).max(0.0);
        let mut next = vec![0.0; 2 * n + 1];
        for (i, &q) in lead.iter().enumerate() {
            if q != 0.0 {
                next[i] += q * tie;
                next[i + 1] += q * win;
                next[i - 1] += q * loss;
            }
        }
        lead = next;
    }
    let won: f64 = lead[n + 1..].iter().sum();
    Some((won + lead[n] / 2.0).clamp(0.0, 1.0))
}

/// A category matchup's chance from its races (`matchup_odds.categories_chance`); None without one.
pub fn chance(races: &[Race]) -> Option<f64> {
    let left = (share_left(races, 0), share_left(races, 1));
    week_chance(&races.iter().map(|r| race_outcome(r, left)).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(key: &str) -> Category {
        Category { key: key.into(), higher_is_better: key != "tov", numerator: None, denominator: None }
    }

    fn fg() -> Category {
        Category {
            key: "fg_pct".into(),
            higher_is_better: true,
            numerator: Some("fgm".into()),
            denominator: Some("fga".into()),
        }
    }

    fn map(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn overlay_adds_counts_and_makes_rates_again() {
        let cats = [cat("pts"), fg()];
        let base =
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5)]), raw: Some(map(&[("fgm", 100.0), ("fga", 200.0)])) };
        let out = overlay(&cats, &base, &map(&[("pts", 50.0), ("fgm", 20.0), ("fga", 30.0)]));
        assert_eq!(out["pts"], 350.0);
        assert_eq!(out["fg_pct"], 0.5217); // 120 of 230
                                           // without the makes and attempts so far, a rate stands as it is
        let bare = Base { raw: None, ..base };
        assert_eq!(overlay(&cats, &bare, &map(&[("fgm", 20.0), ("fga", 30.0)]))["fg_pct"], 0.5);
    }

    #[test]
    fn compare_counts_a_record_and_turnovers_against() {
        let cats = [cat("pts"), cat("tov"), fg(), cat("blk")];
        let you = map(&[("pts", 300.0), ("tov", 20.0), ("fg_pct", 0.5000001), ("blk", 10.0)]);
        let opp = map(&[("pts", 280.0), ("tov", 25.0), ("fg_pct", 0.5), ("blk", 12.0)]);
        assert_eq!(compare(&cats, &you, &opp), Record { wins: 2, losses: 1, ties: 1 });
    }

    #[test]
    fn a_settled_week_and_a_coin_flip() {
        let cats = [cat("pts"), cat("reb"), cat("ast")];
        let base = [
            Base { totals: map(&[("pts", 500.0), ("reb", 200.0), ("ast", 120.0)]), raw: None },
            Base { totals: map(&[("pts", 300.0), ("reb", 120.0), ("ast", 60.0)]), raw: None },
        ];
        // the week is over and you lead everything
        let done = chance(&races(&cats, &base, [&base[0].totals, &base[1].totals])).unwrap();
        assert_eq!(done, 1.0);
        // level now with the same still to come: a coin flip
        let even = [base[0].clone(), base[0].clone()];
        let fin = map(&[("pts", 700.0), ("reb", 280.0), ("ast", 170.0)]);
        let c = chance(&races(&cats, &even, [&fin, &fin])).unwrap();
        assert!((c - 0.5).abs() < 1e-9, "{c}");
        assert_eq!(chance(&[]), None);
    }

    #[test]
    fn a_settled_rate_within_the_tie_band_is_level() {
        // the week is over: points level, shooting a hair apart, as `compare` calls it two ties
        let cats = [cat("pts"), fg()];
        let base = [
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5000001)]), raw: None },
            Base { totals: map(&[("pts", 300.0), ("fg_pct", 0.5)]), raw: None },
        ];
        let c = chance(&races(&cats, &base, [&base[0].totals, &base[1].totals])).unwrap();
        assert!((c - 0.5).abs() < 1e-9, "{c}");
    }
}
