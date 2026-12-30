//! A league's scoring as one figure per game its sport can price: the points of a points league, and
//! the category value of a category league ("Facts in Python, processing in Rust", step 7b).
//!
//! **Category value.** The backend's `services/scoring/category_value.py` on the model's lines: a
//! line's summed per-game z-score over the league's categories, `max(0, 25 + 5 x z_sum)`, so a
//! pool-average player is worth about 25 a game, like a points player, and every desk that orders
//! by points orders a category league by it. The pool is every player the sport's model projects, at
//! his line per game played (`Source::pools`). A counting category is z-scored on its count (a
//! double-double's is its chance); a shooting category on the makes beyond a pool-average shooter on
//! the same attempts (`m - pool_rate x a`). Every part is a weight on the line, so the value is a
//! `Scoring` with `offsets`: the same pricer as points.
//!
//! **Two kinds of player.** Where a sport has more than one (baseball's hitters and pitchers), each is
//! measured against his own kind, on the categories his kind's lines hold: a pitcher isn't below
//! average for hitting no home runs. Each kind's value then starts at an offset of its own.
//!
//! **A rate of two ratios** (OPS) counts both, each by what its makes are worth to the sum: a
//! pool-average player's at bats and trips to the plate say how much.
//!
//! A category no pool's lines hold (basketball's have no offensive rebounds, fouls, minutes or games)
//! is left out, as the backend's category value leaves out what its stored lines can't rank.

use std::collections::BTreeMap;

use sport::{PositionWeights, Scoring, Source, Sport, StatLine};

use crate::valuation::{fsum, malformed, Category, Part};
use crate::Refused;

/// The category value's scale (`category_value.py`).
pub const CATEGORY_VALUE_OFFSET: f64 = 25.0;
pub const CATEGORY_VALUE_SCALE: f64 = 5.0;
/// A pool whose spread is below this scores everyone 0 on that category (`category_rank._z_scores`).
pub(crate) const DEGENERATE_SD: f64 = 1e-12;

/// Population mean and standard deviation (`statistics.fmean`, `pstdev`).
fn spread(xs: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    let mean = fsum(xs.iter().copied()) / n;
    let var = fsum(xs.iter().map(|x| (x - mean) * (x - mean))) / n;
    (mean, var.max(0.0).sqrt())
}

/// A category over a pool, as stats and what one of each is worth: the count itself, or the makes of a
/// rate beyond a pool-average shooter's on the same attempts. None: the pool's lines can't make it.
fn made<'a>(c: &'a Category, pool: &[StatLine]) -> Option<Vec<(&'a str, f64)>> {
    let holds = |key: &str| pool.iter().any(|l| l.contains_key(key));
    if !c.is_rate() {
        return holds(&c.key).then(|| vec![(c.key.as_str(), 1.0)]);
    }
    let sum = |key: &str| fsum(pool.iter().map(|l| l.get(key).copied().unwrap_or(0.0)));
    let over = |a: f64, b: f64| if b > 0.0 { a / b } else { 0.0 };
    let parts: Vec<Part> = c.parts().collect();
    if !parts.iter().all(|p| holds(p.numerator) && holds(p.denominator)) {
        return None;
    }
    // a second ratio's makes count for as much more or less as its attempts are fewer or more
    let first = over(parts[0].per, sum(parts[0].denominator));
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let attempts = sum(p.denominator);
        let worth = if i == 0 { 1.0 } else { over(over(p.per, attempts), first) };
        out.push((p.numerator, worth));
        out.push((p.denominator, -(worth * over(sum(p.numerator), attempts))));
    }
    Some(out)
}

/// A category league's value as weights on a line (see the module docstring), z-scored over `pools`
/// (each kind of player, at each projected player's line per game played). Refused when no category is
/// one the lines hold; over empty pools nobody is priced, so nothing is weighted.
pub fn category_scoring(categories: &[Category], pools: &[Vec<StatLine>], code: &str) -> Result<Scoring, Refused> {
    let mut out = Scoring { offsets: vec![CATEGORY_VALUE_OFFSET; pools.len()], ..Scoring::default() };
    if pools.iter().all(Vec::is_empty) {
        return Ok(out);
    }
    let mut held = false;
    for c in categories {
        // the kind it is about: no two hold the same stat
        let Some((kind, made)) = pools.iter().enumerate().find_map(|(i, pool)| Some((i, made(c, pool)?))) else {
            continue;
        };
        held = true;
        let on = |l: &StatLine| made.iter().map(|(key, worth)| worth * l.get(key).copied().unwrap_or(0.0)).sum();
        let xs: Vec<f64> = pools[kind].iter().map(on).collect();
        let (mean, sd) = spread(&xs);
        if sd <= DEGENERATE_SD {
            continue;
        }
        let k = CATEGORY_VALUE_SCALE * (if c.higher_is_better { 1.0 } else { -1.0 }) / sd;
        for (key, worth) in made {
            *out.weights.entry(key.to_string()).or_insert(0.0) += k * worth;
        }
        out.offsets[kind] -= k * mean;
    }
    if !held {
        return Err(Refused::new(code, "no category is one the engine's line can make"));
    }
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
        None => {
            Ok(Scoring { weights: weights.clone(), position_weights: position_weights.clone(), offsets: Vec::new() })
        }
        Some(_) if !weights.is_empty() || !position_weights.is_empty() => {
            Err(Refused::new(code, "a league scores points or categories, not both"))
        }
        Some(cats) => category_scoring(cats, &source.map(|s| s.pools()).unwrap_or_default(), code),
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
        if let Some(why) = malformed(c) {
            return Err(Refused::new(code, why));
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
        l.iter().map(|(k, x)| x * s.weight(k, None)).sum::<f64>() + s.offset(0)
    }

    /// Over one kind of player.
    fn over(categories: &[Category], pool: &[StatLine]) -> Result<Scoring, Refused> {
        category_scoring(categories, &[pool.to_vec()], "X")
    }

    fn cat(key: &str) -> Category {
        Category::count(key, key != "tov")
    }

    fn rate(key: &str, n: &str, d: &str) -> Category {
        Category::rate(key, true, n, d, 1.0)
    }

    #[test]
    fn category_value_is_the_backends_z_sum_on_a_points_scale() {
        // three players: the z-scores of points over the pool are -1.2247, 0, 1.2247
        let pool = [10.0, 20.0, 30.0].map(|pts| line(&[("pts", pts)]));
        let w = over(&[cat("pts")], &pool).unwrap();
        let values: Vec<f64> = pool.iter().map(|l| value(&w, l)).collect();
        assert!((values[0] - (25.0 - 5.0 * 1.224_744_871)).abs() < 1e-6, "{values:?}");
        assert!((values[1] - 25.0).abs() < 1e-9);
        assert!((values[2] - (25.0 + 5.0 * 1.224_744_871)).abs() < 1e-6);
        // the turnover category counts against: more turnovers, less value
        let (a, b) = (line(&[("tov", 1.0)]), line(&[("tov", 3.0)]));
        let w = over(&[cat("tov")], &[a.clone(), b.clone()]).unwrap();
        assert!(value(&w, &a) > value(&w, &b));
    }

    #[test]
    fn a_shooting_category_counts_makes_beyond_a_pool_shooter() {
        // FG%: the pool shoots 50%; 10/20 is average, 12/20 is two makes beyond, 1/2 is average
        let shot = |m: f64, a: f64| line(&[("fgm", m), ("fga", a)]);
        let (avg, good, few, bad) = (shot(10.0, 20.0), shot(12.0, 20.0), shot(1.0, 2.0), shot(7.0, 18.0));
        let pool = [avg.clone(), good.clone(), few.clone(), bad.clone()];
        let w = over(&[rate("fg_pct", "fgm", "fga")], &pool).unwrap();
        assert!(value(&w, &good) > value(&w, &avg));
        assert!(value(&w, &bad) < value(&w, &few));
        // a 50% shooter is the same whatever his volume
        assert!((value(&w, &avg) - value(&w, &few)).abs() < 1e-9);
    }

    #[test]
    fn a_category_the_line_cannot_make_is_left_out() {
        let pool = [line(&[("pts", 10.0), ("reb", 5.0)]), line(&[("pts", 20.0), ("reb", 9.0)])];
        let with = over(&[cat("pts"), cat("oreb"), cat("pf")], &pool).unwrap();
        let without = over(&[cat("pts")], &pool).unwrap();
        assert_eq!(with, without);
        assert!(over(&[cat("oreb")], &pool).is_err());
        assert!(check_categories(&[Category { numerator: Some("fgm".into()), ..cat("fg_pct") }], "X").is_err());
    }

    #[test]
    fn a_double_double_category_prices_the_chance() {
        let (big, guard) = (line(&[("dd", 0.7)]), line(&[("dd", 0.05)]));
        let w = over(&[cat("dd")], &[big.clone(), guard.clone()]).unwrap();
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

    #[test]
    fn a_hitter_and_a_pitcher_are_each_measured_against_their_own_kind() {
        let of = |stats: &[(&'static str, f64)]| -> StatLine { stats.iter().copied().collect() };
        let hitters = vec![
            of(&[("hr", 0.1), ("h", 1.0), ("ab", 4.0)]),
            of(&[("h", 1.2), ("ab", 4.0)]),
            of(&[("hr", 0.2), ("h", 0.8), ("ab", 4.0)]),
        ];
        let pitchers = vec![
            of(&[("er", 2.0), ("outs", 18.0), ("k", 6.0)]),
            of(&[("er", 4.0), ("outs", 15.0), ("k", 3.0)]),
            of(&[("er", 0.3), ("outs", 3.0), ("sv", 0.5)]),
        ];
        let era = Category::rate("era", false, "er", "outs", 27.0);
        let cats = [cat("hr"), rate("avg", "h", "ab"), cat("k"), cat("sv"), era.clone()];
        let s = category_scoring(&cats, &[hitters.clone(), pitchers.clone()], "X").unwrap();
        let on = |l: &StatLine, kind: usize| l.iter().map(|(k, x)| x * s.weight(k, None)).sum::<f64>() + s.offset(kind);
        for (kind, pool) in [&hitters, &pitchers].into_iter().enumerate() {
            let values: Vec<f64> = pool.iter().map(|l| on(l, kind)).collect();
            // an average one of either kind is worth 25, though no two of them share a stat
            assert!((values.iter().sum::<f64>() / 3.0 - 25.0).abs() < 1e-9, "{values:?}");
        }
        // the first player holds none of the pitchers' stats, and each counts all the same
        assert!(["hr", "h", "k", "sv", "er", "outs"].iter().all(|k| s.weights.contains_key(*k)));
        assert!(s.weight("er", None) < 0.0 && s.weight("outs", None) > 0.0);
        // one kind alone is what it was beside the other
        let alone = over(&[cat("hr"), rate("avg", "h", "ab")], &hitters).unwrap();
        assert_eq!((alone.weight("h", None), alone.offset(0)), (s.weight("h", None), s.offset(0)));
        // what an ERA is counted per moves nobody past anybody
        let per_out = Category { per: 1.0, ..era.clone() };
        assert_eq!(over(&[era], &pitchers).unwrap(), over(&[per_out], &pitchers).unwrap());
    }

    #[test]
    fn ops_counts_a_walk_and_a_homer_by_what_each_adds_to_it() {
        let of = |on_base: f64, tb: f64| -> StatLine {
            [("on_base", on_base), ("on_base_pa", 4.4), ("tb", tb), ("ab", 4.0)].into_iter().collect()
        };
        let ops = Category {
            plus: Some(crate::valuation::Ratio { numerator: "tb".into(), denominator: "ab".into(), per: 1.0 }),
            ..rate("ops", "on_base", "on_base_pa")
        };
        let pool = [of(1.4, 1.6), of(1.2, 2.0), of(1.8, 1.2)];
        let s = over(std::slice::from_ref(&ops), &pool).unwrap();
        // everybody has the same at bats here, so a player's value goes exactly by his OPS
        let by_ops = |l: &StatLine| ops.rate_of(|k| l[k]).unwrap();
        let (a, b, c) = (&pool[0], &pool[1], &pool[2]);
        let slope = (value(&s, a) - value(&s, b)) / (by_ops(a) - by_ops(b));
        assert!(slope > 0.0 && ((value(&s, c) - value(&s, b)) - slope * (by_ops(c) - by_ops(b))).abs() < 1e-9);
    }
}
