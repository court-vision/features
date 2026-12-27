//! The recorded answers under `tests/`: gzipped JSON, read, written, and compared to the last bit.

use std::io::{Read, Write};
use std::path::PathBuf;

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;

fn path(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", name].iter().collect()
}

/// A file's text, `name` as it is under `tests/`.
pub fn read(name: &str) -> String {
    let mut out = String::new();
    GzDecoder::new(std::fs::File::open(path(name)).unwrap()).read_to_string(&mut out).unwrap();
    out
}

/// Writes one. The same text makes the same file: no time goes into it.
pub fn write(name: &str, text: &str) {
    let mut out = GzEncoder::new(Vec::new(), Compression::best());
    out.write_all(text.as_bytes()).unwrap();
    std::fs::write(path(name), out.finish().unwrap()).unwrap();
}

/// Where two answers first differ, numbers compared bit for bit (a whole number and its float are
/// the same number: JSON has one kind).
pub fn first_difference(path: &str, ours: &Value, recorded: &Value) -> Option<String> {
    match (ours, recorded) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            (a.to_bits() != b.to_bits()).then(|| format!("{path}: {a:?} here, {b:?} recorded"))
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{path}: {} here, {} recorded", a.len(), b.len()));
            }
            a.iter().zip(b).enumerate().find_map(|(i, (a, b))| first_difference(&format!("{path}[{i}]"), a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() || a.keys().any(|key| !b.contains_key(key)) {
                let (a, b): (Vec<_>, Vec<_>) = (a.keys().collect(), b.keys().collect());
                return Some(format!("{path}: keys {a:?} here, {b:?} recorded"));
            }
            a.iter().find_map(|(key, value)| first_difference(&format!("{path}.{key}"), value, &b[key]))
        }
        (a, b) => (a != b).then(|| format!("{path}: {a} here, {b} recorded")),
    }
}
