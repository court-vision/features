//! How far a week's totals stray from what they are projected at, stat by stat: what the odds of a
//! category matchup are worked out from.
//!
//! A count still to come has a variance of so much for each one of it. A rate's shrinks as more of what
//! it is counted over is behind it, so it is said for one try, or one out, and laid over how many a
//! week has.
//!
//! **Basketball's** are the backend's prototype's (`services/matchup_odds.py`), not calibrated against
//! results.
//!
//! **Baseball's** are how far a team's week strayed from its own season's average, in 2,370 weeks of
//! one public 14-team league, 2019 to 2026. What the projection itself is taken to be off by is taken
//! out of the counts, because the odds add that on their own. A manager doesn't know that average ahead
//! of a week, so a projection that is off by more than that share is trusted a little too much. OPS and
//! OBP leave out the hit batters and sacrifice flies that league's read doesn't have. A save's and a
//! win's share, nobody measured: they are taken as tries like any other.

use crate::Sport;

/// What makes a rate stray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RateSpread {
    /// A share of tries, each made or not: a field goal, a hit at bat. `spread` is 1 where every try is
    /// alike, and above it where some are easier than others.
    Tries { spread: f64, typical: f64 },
    /// So much of something over so much of something else: the bases of an at bat, the earned runs of
    /// nine innings. `spread` is the variance over one out (or at bat), for each unit of the rate.
    Over { spread: f64, typical: f64 },
    /// Over a whole week it strays by this share of itself.
    Week(f64),
}

impl RateSpread {
    /// The variance one more try (or at bat, or out) brings to what the rate is made of, counted in
    /// units of the rate: a player's makes beyond an average one's on the same tries. Nothing for a rate
    /// that is only known to stray by the week.
    pub fn of_one(self, rate: f64) -> f64 {
        match self {
            RateSpread::Tries { spread, .. } => {
                let rate = rate.clamp(0.0, 1.0);
                spread * rate * (1.0 - rate)
            }
            RateSpread::Over { spread, .. } => spread * rate.max(0.0),
            RateSpread::Week(_) => 0.0,
        }
    }

    /// The variance of a side's final rate, projected at `rate` with `share` of the week still to come.
    /// `taken` is what it is counted over so far (attempts, outs), when the read says.
    pub fn variance(self, rate: f64, share: f64, taken: Option<f64>) -> f64 {
        let share = share.clamp(0.0, 1.0);
        // the week's tries: those taken scaled up by the share left, once enough has been played
        let total = |typical: f64| match taken {
            Some(t) if t != 0.0 && share < 0.85 => t / (1.0 - share),
            _ => typical,
        };
        match self {
            RateSpread::Tries { spread, typical } => {
                let (rate, total) = (rate.clamp(0.0, 1.0), total(typical));
                spread * rate * (1.0 - rate) * (total * share) / (total * total)
            }
            RateSpread::Over { spread, typical } => {
                let total = total(typical);
                spread * rate.max(0.0) * (total * share) / (total * total)
            }
            RateSpread::Week(sd) => (sd * rate.abs()).powi(2) * share,
        }
    }
}

const NBA_COUNTS: [(&str, f64); 16] = [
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
const MLB_COUNTS: [(&str, f64); 26] = [
    ("ab", 0.3),
    ("pa", 0.3),
    ("h", 0.75),
    ("1b", 0.85),
    ("2b", 1.0),
    ("3b", 1.1),
    ("hr", 1.05),
    ("xbh", 0.95),
    ("tb", 2.0),
    ("r", 0.95),
    ("rbi", 1.5),
    ("bb", 1.0),
    ("so", 0.6),
    ("sb", 1.2),
    ("outs", 3.8),
    ("tbf", 5.9),
    ("k", 1.8),
    ("p_h", 2.2),
    ("p_bb", 1.4),
    ("p_r", 2.3),
    ("er", 2.3),
    ("w", 0.75),
    ("l", 0.75),
    ("hld", 0.95),
    ("svhd", 0.9),
    ("qs", 0.7),
];

impl Sport {
    /// The variance of a count still to come, for each one of it.
    pub fn count_spread(self, stat: &str) -> f64 {
        let (known, else_is): (&[(&str, f64)], f64) = match self {
            Sport::Nba | Sport::Nfl => (&NBA_COUNTS, 1.5),
            Sport::Mlb => (&MLB_COUNTS, 1.0),
        };
        known
            .iter()
            .find(|(k, _)| *k == stat)
            .map_or(else_is, |(_, v)| *v)
    }

    /// What makes one of its rates stray, and what a roster's typical week counts it over.
    pub fn rate_spread(self, stat: &str) -> RateSpread {
        // a roster shoots at many rates, not one: wider than a single binomial
        let shot = |typical| RateSpread::Tries {
            spread: 1.25,
            typical,
        };
        let tries = |typical| RateSpread::Tries {
            spread: 1.1,
            typical,
        };
        let over = |spread, typical| RateSpread::Over { spread, typical };
        match (self, stat) {
            (Sport::Nba, "fg_pct") => shot(420.0),
            (Sport::Nba, "ft_pct") => shot(110.0),
            (Sport::Nba, "fg3_pct") => shot(150.0),
            (Sport::Mlb, "avg") => tries(260.0),
            (Sport::Mlb, "obp") => tries(290.0),
            (Sport::Mlb, "p_obp") => tries(210.0),
            (Sport::Mlb, "wpct") => tries(9.0),
            (Sport::Mlb, "svpct") => tries(4.0),
            (Sport::Mlb, "slg") => over(2.2, 260.0),
            (Sport::Mlb, "ops") => over(2.7, 290.0),
            (Sport::Mlb, "era") => over(2.2 * 27.0, 225.0),
            (Sport::Mlb, "whip") => over(1.5 * 3.0, 225.0),
            (Sport::Mlb, "k9") => over(0.8 * 27.0, 225.0),
            (Sport::Mlb, "kbb") => over(4.7, 25.0),
            // assists for each turnover, and whatever else nobody measured
            _ => RateSpread::Week(0.12),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sd(stat: &str, rate: f64) -> f64 {
        Sport::Mlb
            .rate_spread(stat)
            .variance(rate, 1.0, None)
            .sqrt()
    }

    #[test]
    fn a_baseball_teams_whole_week_strays_as_far_as_it_was_seen_to() {
        for (stat, rate, seen) in [
            ("avg", 0.254, 0.029),
            ("slg", 0.430, 0.060),
            ("obp", 0.321, 0.029),
            ("ops", 0.751, 0.084),
            ("era", 4.085, 1.084),
            ("whip", 1.265, 0.167),
            ("k9", 8.89, 0.95),
            ("kbb", 3.05, 0.83),
        ] {
            let got = sd(stat, rate);
            assert!(
                (got / seen - 1.0).abs() < 0.12,
                "{stat}: {got:.3} for {seen}"
            );
        }
    }

    #[test]
    fn a_weeks_tries_one_by_one_make_the_weeks_variance() {
        for (stat, rate, tries) in [
            ("avg", 0.254, 260.0),
            ("era", 4.085, 225.0),
            ("ops", 0.751, 290.0),
        ] {
            let spread = Sport::Mlb.rate_spread(stat);
            let week = spread.variance(rate, 1.0, None);
            assert!(
                (spread.of_one(rate) * tries / (tries * tries) / week - 1.0).abs() < 1e-12,
                "{stat}"
            );
        }
        assert_eq!(RateSpread::Week(0.12).of_one(2.0), 0.0);
    }

    #[test]
    fn a_rate_strays_less_the_more_of_the_week_is_over() {
        let era = Sport::Mlb.rate_spread("era");
        let left = |share: f64, outs: f64| era.variance(4.0, share, Some(outs));
        assert!(left(0.5, 110.0) < era.variance(4.0, 1.0, None));
        assert!(left(0.1, 200.0) < left(0.5, 110.0));
        assert_eq!(left(0.0, 220.0), 0.0);
        // twice the innings, half the variance
        assert!((left(0.5, 220.0) * 2.0 - left(0.5, 110.0)).abs() < 1e-12);
    }

    #[test]
    fn every_stat_with_a_spread_of_its_own_is_one_of_its_sports() {
        let named = |sport: Sport, counts: &[(&'static str, f64)]| {
            for (stat, _) in counts {
                assert_eq!(sport.is_rate(stat), Some(false), "{stat}");
            }
        };
        named(Sport::Nba, &NBA_COUNTS);
        named(Sport::Mlb, &MLB_COUNTS);
        for stat in Sport::Mlb.rates() {
            let own = Sport::Mlb.rate_spread(stat);
            assert_ne!(own, RateSpread::Week(0.12), "{stat}");
        }
    }
}
