//! Times the Rust trade finder on every recorded search (best of 5) against Python's recorded time.
//! `cargo run --release --example trade_bench`
use std::io::{BufRead, BufReader};
use std::time::Instant;

use flate2::read::GzDecoder;
use serde_json::Value;

use optimizer::trade_find::{find_trades, TradeRequest};

fn main() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/trade_find.jsonl.gz");
    let mut rows = vec![];
    for line in BufReader::new(GzDecoder::new(std::fs::File::open(path).unwrap())).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if !case["error"].is_null() {
            continue;
        }
        let req: TradeRequest = serde_json::from_value(case["request"].clone()).unwrap();
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            find_trades(&req).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        rows.push((case["python_ms"].as_f64().unwrap_or(0.0), best, case["name"].as_str().unwrap().to_string()));
    }
    rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    for (py, rs, name) in rows.iter().take(10) {
        println!("{name:12} python {py:8.1} ms  rust {rs:7.2} ms  {:.0}x", py / rs);
    }
    let (py, rs) = rows.iter().fold((0.0, 0.0), |a, r| (a.0 + r.0, a.1 + r.1));
    println!("all {}: python {py:.0} ms, rust {rs:.1} ms, {:.0}x", rows.len(), py / rs);
}
