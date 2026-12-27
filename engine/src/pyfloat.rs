//! Python's float arithmetic where it is not plain IEEE: what the model's sums and rounding are done
//! with. The rows stored before the model was ported were Python's, and adding up another way would move
//! the last digits of every one after them.
//!
//! - `sum`: Python 3.12's `sum()` of floats is compensated (Neumaier), so it is not a left-to-right
//!   fold. Loops that add with `+=` in Python stay plain additions here.
//! - `round`: `round(x, n)` rounds the exact binary value half to even, which is what Rust's
//!   fixed-precision formatting does, and reads the decimal back.
//! - `min` and `max` return the first argument on a tie, as Python's do.
//! - `pow` goes through the C library's `pow`, as Python's `**` does, and never through a rewrite
//!   the compiler might make of a constant base or exponent.

use std::hint::black_box;

/// `sum(values)` as CPython 3.12 adds floats: Neumaier's compensated sum, the compensation added at
/// the end. An empty sum is 0.
pub fn sum<I: IntoIterator<Item = f64>>(values: I) -> f64 {
    let mut total = 0.0f64;
    let mut c = 0.0f64;
    for x in values {
        let t = total + x;
        if total.abs() >= x.abs() {
            c += (total - t) + x;
        } else {
            c += (x - t) + total;
        }
        total = t;
    }
    if c != 0.0 && c.is_finite() {
        total += c;
    }
    total
}

/// `round(x, digits)`: the decimal nearest the exact value, ties to even, as the nearest float.
pub fn round(x: f64, digits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", digits, x).parse().expect("a formatted float parses")
}

/// `round(x)` to an integer: ties to even.
pub fn round_int(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `min(a, b)`: `a` unless `b` is smaller.
pub fn min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// `max(a, b)`: `a` unless `b` is larger.
pub fn max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// `min(max(x, low), high)`.
pub fn clamp(x: f64, low: f64, high: f64) -> f64 {
    min(max(x, low), high)
}

/// `base ** exponent`, through the C library's `pow` as Python's float power is.
pub fn pow(base: f64, exponent: f64) -> f64 {
    black_box(base).powf(black_box(exponent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_like_python() {
        // sum([0.1] * 10) is exactly 1.0 in Python 3.12; a plain fold gives 0.9999999999999999
        assert_eq!(sum(std::iter::repeat_n(0.1, 10)), 1.0);
        assert_eq!(sum([1e100, 1.0, -1e100, 1.0]), 2.0);
        assert_eq!(sum(Vec::<f64>::new()), 0.0);
    }

    #[test]
    fn rounds_half_to_even_on_the_exact_value() {
        assert_eq!(round(0.125, 2), 0.12);
        assert_eq!(round(0.375, 2), 0.38);
        assert_eq!(round(2.675, 2), 2.67); // 2.67499999...
        assert_eq!(round(1.35, 1), 1.4); // 1.350000000000000088...
        assert_eq!(round(12.25, 1), 12.2);
        assert_eq!(round_int(2.5), 2);
        assert_eq!(round_int(3.5), 4);
    }

    #[test]
    fn ties_keep_the_first() {
        assert!(max(-0.0, 0.0).is_sign_negative());
        assert!(min(0.0, -0.0).is_sign_positive());
    }
}
