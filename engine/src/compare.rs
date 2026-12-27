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

/// The first place two rows differ, as `path: stored <a> built <b>`.
pub fn first_difference(path: &str, stored: &Value, built: &Value) -> Option<String> {
    match (stored, built) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let d = match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => first_difference(&format!("{path}.{k}"), p, q),
                    (Some(p), None) => Some(format!("{path}.{k}: stored {p} built (missing)")),
                    (None, Some(q)) => Some(format!("{path}.{k}: stored (missing) built {q}")),
                    (None, None) => None,
                };
                if d.is_some() {
                    return d;
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(i, (p, q))| first_difference(&format!("{path}[{i}]"), p, q))
        }
        _ if same(stored, built) => None,
        _ => Some(format!("{path}: stored {stored} built {built}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_agree_as_numbers_and_a_missing_key_is_named() {
        assert!(same(&json!({"a": 0, "b": null}), &json!({"b": null, "a": 0.0})));
        assert!(!same(&json!({"a": 1, "team": null}), &json!({"a": 1})));
        assert_eq!(
            first_difference("row", &json!({"a": 1, "team": null}), &json!({"a": 1})).as_deref(),
            Some("row.team: stored null built (missing)")
        );
        assert_eq!(
            first_difference("row", &json!({"t": [1, 2.5]}), &json!({"t": [1, 2.25]})).as_deref(),
            Some("row.t[1]: stored 2.5 built 2.25")
        );
    }
}
