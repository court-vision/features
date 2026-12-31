//! A straight line through some numbers, the least squares that finds one, and how fitted numbers are written
//! down.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Fitted numbers to six digits that count: what a file of them holds.
pub fn rounded(fitted: &impl Serialize) -> Value {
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
    let mut v = serde_json::to_value(fitted).expect("it is numbers and names");
    round(&mut v);
    v
}

/// `at` plus each number times its own weight.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linear {
    pub at: f64,
    pub by: Vec<f64>,
}

impl Linear {
    pub fn of(&self, x: &[f64]) -> f64 {
        debug_assert_eq!(x.len(), self.by.len());
        self.at + x.iter().zip(&self.by).map(|(x, w)| x * w).sum::<f64>()
    }

    /// Fitted on `rows` of (numbers, what came of them), held by `hold` (`Sums::line`).
    pub fn fit(rows: &[(Vec<f64>, f64)], hold: f64) -> Linear {
        let mut sums = Sums::default();
        rows.iter().for_each(|(x, y)| sums.add(x, *y));
        sums.line(hold)
    }
}

/// All that a least squares needs of its rows, so that they needn't be kept, and so that the sums of one part of
/// them add to another's.
#[derive(Clone, Debug, Default)]
pub struct Sums {
    n: f64,
    /// Of the numbers, then of what came of them.
    mean: Vec<f64>,
    /// How each strays with each: the lower half.
    with: Vec<Vec<f64>>,
}

impl Sums {
    pub fn add(&mut self, x: &[f64], y: f64) {
        let one = Sums {
            n: 1.0,
            mean: x.iter().copied().chain([y]).collect(),
            with: Vec::new(),
        };
        self.join(&one);
    }

    /// The rows of `other` too.
    pub fn join(&mut self, other: &Sums) {
        if other.n == 0.0 {
            return;
        }
        let k = other.mean.len();
        if self.n == 0.0 {
            self.mean = vec![0.0; k];
            self.with = (0..k).map(|i| vec![0.0; i + 1]).collect();
        }
        let n = self.n + other.n;
        let off: Vec<f64> = other
            .mean
            .iter()
            .zip(&self.mean)
            .map(|(theirs, ours)| theirs - ours)
            .collect();
        for i in 0..k {
            for j in 0..=i {
                self.with[i][j] += off[i] * off[j] * self.n * other.n / n;
                self.with[i][j] += other.with.get(i).map_or(0.0, |row| row[j]);
            }
        }
        for (mean, off) in self.mean.iter_mut().zip(&off) {
            *mean += off * other.n / n;
        }
        self.n = n;
    }

    pub fn rows(&self) -> f64 {
        self.n
    }

    /// The same rows, each counting as `weight` of one.
    pub fn times(&self, weight: f64) -> Sums {
        let with = self
            .with
            .iter()
            .map(|row| row.iter().map(|sum| sum * weight).collect());
        Sums {
            n: self.n * weight,
            mean: self.mean.clone(),
            with: with.collect(),
        }
    }

    /// The line through them. `hold` pulls every weight toward nothing, counted in rows and with each number
    /// measured in its own spread, so that two numbers that say the same share the weight. A number that never
    /// changes gets none.
    pub fn line(&self, hold: f64) -> Linear {
        let Some(k) = self.mean.len().checked_sub(1) else {
            return Linear::default();
        };
        let spread: Vec<f64> = (0..k).map(|i| (self.with[i][i] / self.n).sqrt()).collect();
        let scale = |i: usize| {
            if spread[i] > 1e-9 {
                1.0 / spread[i]
            } else {
                0.0
            }
        };
        let mut a = vec![vec![0.0; k]; k];
        for i in 0..k {
            for j in 0..=i {
                a[i][j] = self.with[i][j] * scale(i) * scale(j);
            }
            a[i][i] += hold;
        }
        let b = (0..k).map(|i| self.with[k][i] * scale(i)).collect();
        let w = solve(&mut a, b);
        let by: Vec<f64> = (0..k).map(|i| w[i] * scale(i)).collect();
        let at = self.mean[k] - by.iter().zip(&self.mean).map(|(w, m)| w * m).sum::<f64>();
        Linear { at, by }
    }
}

/// `a x = b` for a symmetric positive `a`, of which only the lower half is read (Cholesky).
pub fn solve(a: &mut [Vec<f64>], mut b: Vec<f64>) -> Vec<f64> {
    let k = b.len();
    for i in 0..k {
        for j in 0..=i {
            let dot: f64 = (0..j).map(|m| a[i][m] * a[j][m]).sum();
            a[i][j] = if i == j {
                (a[i][i] - dot).max(1e-12).sqrt()
            } else {
                (a[i][j] - dot) / a[j][j]
            };
        }
        let dot: f64 = (0..i).map(|m| a[i][m] * b[m]).sum();
        b[i] = (b[i] - dot) / a[i][i];
    }
    for i in (0..k).rev() {
        let dot: f64 = (i + 1..k).map(|m| a[m][i] * b[m]).sum();
        b[i] = (b[i] - dot) / a[i][i];
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_the_line_the_numbers_lie_on() {
        let rows: Vec<(Vec<f64>, f64)> = (0..60)
            .map(|i| {
                let (a, b) = ((i % 7) as f64, (i % 11) as f64 * 3.0);
                (vec![a, b, 5.0], 2.0 + 1.5 * a - 0.25 * b)
            })
            .collect();
        let line = Linear::fit(&rows, 0.0);
        assert!(
            (line.at - 2.0).abs() < 1e-9
                && (line.by[0] - 1.5).abs() < 1e-9
                && (line.by[1] + 0.25).abs() < 1e-9
        );
        // a number that never changes says nothing
        assert_eq!(line.by[2], 0.0);
        assert!((line.of(&[2.0, 3.0, 5.0]) - 4.25).abs() < 1e-9);
        // held hard, it answers the average
        assert!(Linear::fit(&rows, 1e9).by[0].abs() < 1e-6);
        // two halves of the rows add up to all of them
        let half = |rows: &[(Vec<f64>, f64)]| {
            let mut sums = Sums::default();
            rows.iter().for_each(|(x, y)| sums.add(x, *y));
            sums
        };
        let mut both = half(&rows[..25]);
        both.join(&half(&rows[25..]));
        both.join(&Sums::default());
        assert_eq!(both.rows(), 60.0);
        let again = both.line(0.0);
        assert!((again.at - line.at).abs() < 1e-9 && (again.by[0] - line.by[0]).abs() < 1e-9);
    }
}
