//! Comparing a row the engine built with the row the data platform stored: as numbers, so an int
//! 0 and a float 0.0 agree, and a key either side lacks counts as a difference.

use serde_json::Value;

/// Whether two rows (or any two values in them) say the same thing.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// The first place two rows differ, as `path: python <a> rust <b>`.
pub fn first_difference(path: &str, python: &Value, rust: &Value) -> Option<String> {
    match (python, rust) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (p, q) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if let Some(d) = first_difference(&format!("{path}.{k}"), p, q) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(i, (p, q))| first_difference(&format!("{path}[{i}]"), p, q))
        }
        _ if same(python, rust) => None,
        _ => Some(format!("{path}: python {python} rust {rust}")),
    }
}
