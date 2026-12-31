//! What a line is worth under a league's scoring: each stat times its weight. A stat that is worked out from others
//! (`stats::parts`) pays through them.

use sport::{Scoring, StatLine};

use crate::stats::{parts, Kind, Line, N};

/// Every key a baseball league's weight may be on. A category that is a rate is laid on its counts before it
/// comes here.
pub fn stats() -> Vec<&'static str> {
    let of = |kind: Kind| kind.keys().iter().copied().chain(parts(kind).map(|(key, _)| key));
    Kind::ALL.into_iter().flat_map(of).collect()
}

/// A league's weights as a line of one kind takes them, for a player of one position.
#[derive(Clone, Debug, PartialEq)]
pub struct Weights {
    line: Line,
    offset: f64,
}

impl Weights {
    pub fn of(scoring: &Scoring, kind: Kind, position: &str) -> Weights {
        let weight = |key: &str| scoring.weight(key, Some(position));
        let mut line = [0.0; N];
        line.iter_mut().zip(kind.keys()).for_each(|(w, key)| *w = weight(key));
        for (key, of) in parts(kind) {
            of.into_iter().for_each(|(i, n)| line[i] += n * weight(key));
        }
        Weights { line, offset: scoring.offset(kind as usize) }
    }

    /// Below 0 for one who is expected to cost his team points.
    pub fn value(&self, line: &Line) -> f64 {
        self.offset + self.line.iter().zip(line).map(|(w, n)| w * n).sum::<f64>()
    }
}

/// The line by stat key, with what is worked out from it.
pub fn stat_line(kind: Kind, line: &Line) -> StatLine {
    let held = kind.keys().iter().copied().zip(line.iter().copied());
    let made = parts(kind).map(|(key, of)| (key, of.into_iter().map(|(i, n)| n * line[i]).sum()));
    held.chain(made).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::at;

    #[test]
    fn a_stat_pays_through_its_parts() {
        let mut line = [0.0; N];
        for (key, n) in [("pa", 4.2), ("1b", 0.7), ("2b", 0.2), ("hr", 0.15), ("bb", 0.4), ("so", 1.0)] {
            line[at(Kind::Hitter, key)] = n;
        }
        let paid = [("tb", 1.0), ("bb", 1.0), ("so", -1.0), ("avg", 5.0)];
        let mut scoring = Scoring::points(&paid.map(|(key, w)| (key.to_string(), w)).into());
        let bases = 0.7 + 2.0 * 0.2 + 4.0 * 0.15;
        let value = |scoring: &Scoring, position| Weights::of(scoring, Kind::Hitter, position).value(&line);
        assert!((value(&scoring, "SS") - (bases + 0.4 - 1.0)).abs() < 1e-12);
        let lines = stat_line(Kind::Hitter, &line);
        assert!((lines["tb"] - bases).abs() < 1e-12 && (lines["ab"] - 3.8).abs() < 1e-12);
        // a position's own weight, and where a hitter's value starts in a category league
        scoring.position_weights.insert("C".into(), [("bb".to_string(), 2.0)].into());
        assert!((value(&scoring, "C") - value(&scoring, "SS") - 0.4).abs() < 1e-12);
        scoring.offsets = vec![-2.0, 7.0];
        assert!((value(&scoring, "SS") - (bases + 0.4 - 1.0 - 2.0)).abs() < 1e-12);
    }

    #[test]
    fn it_names_every_key_a_league_may_pay_for_once() {
        let mut keys = stats();
        keys.sort_unstable();
        let all = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), all);
        assert!(["tb", "so", "k", "svhd", "outs"].iter().all(|key| keys.contains(key)));
    }
}
