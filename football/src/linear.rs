//! A straight line through some numbers, and the least squares that finds one.

use serde::{Deserialize, Serialize};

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

    /// Fitted on `rows` of (numbers, what came of them). `hold` pulls every weight toward nothing, counted in
    /// rows and with each number measured in its own spread, so that two numbers that say the same share
    /// the weight. A number that never changes gets none.
    pub fn fit(rows: &[(Vec<f64>, f64)], hold: f64) -> Linear {
        let Some(k) = rows.first().map(|(x, _)| x.len()) else { return Linear::default() };
        let n = rows.len() as f64;
        let mut mean = vec![0.0; k];
        let mut y_mean = 0.0;
        for (x, y) in rows {
            mean.iter_mut().zip(x).for_each(|(m, x)| *m += x / n);
            y_mean += y / n;
        }
        let mut spread = vec![0.0; k];
        for (x, _) in rows {
            for i in 0..k {
                spread[i] += (x[i] - mean[i]).powi(2) / n;
            }
        }
        spread.iter_mut().for_each(|s| *s = s.sqrt());
        let mut a = vec![vec![0.0; k]; k];
        let mut b = vec![0.0; k];
        let mut z = vec![0.0; k];
        for (x, y) in rows {
            for i in 0..k {
                z[i] = if spread[i] > 1e-9 { (x[i] - mean[i]) / spread[i] } else { 0.0 };
            }
            for i in 0..k {
                b[i] += z[i] * (y - y_mean);
                for j in 0..=i {
                    a[i][j] += z[i] * z[j];
                }
            }
        }
        a.iter_mut().enumerate().for_each(|(i, row)| row[i] += hold);
        let w = solve(&mut a, b);
        let by: Vec<f64> = (0..k).map(|i| if spread[i] > 1e-9 { w[i] / spread[i] } else { 0.0 }).collect();
        Linear { at: y_mean - by.iter().zip(&mean).map(|(w, m)| w * m).sum::<f64>(), by }
    }
}

/// `a x = b` for a symmetric positive `a`, of which only the lower half is read (Cholesky).
fn solve(a: &mut [Vec<f64>], mut b: Vec<f64>) -> Vec<f64> {
    let k = b.len();
    for i in 0..k {
        for j in 0..=i {
            let dot: f64 = (0..j).map(|m| a[i][m] * a[j][m]).sum();
            a[i][j] = if i == j { (a[i][i] - dot).max(1e-12).sqrt() } else { (a[i][j] - dot) / a[j][j] };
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
        assert!((line.at - 2.0).abs() < 1e-9 && (line.by[0] - 1.5).abs() < 1e-9 && (line.by[1] + 0.25).abs() < 1e-9);
        // a number that never changes says nothing
        assert_eq!(line.by[2], 0.0);
        assert!((line.of(&[2.0, 3.0, 5.0]) - 4.25).abs() < 1e-9);
        // held hard, it answers the average
        assert!(Linear::fit(&rows, 1e9).by[0].abs() < 1e-6);
    }
}
