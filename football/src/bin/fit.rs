//! Fit the model on the past seasons and write what the service carries:
//!
//! ```bash
//! cargo run --release --bin fit -- <folder of the files> <version>
//! ```
//!
//! The files are what `python scripts/nfl_history.py` in data-platform writes: the rows of the four `nfl` tables.

use std::path::Path;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, version] = args.as_slice() else { return Err("fit <folder of the files> <version>".into()) };
    let facts = football::facts::files::read(Path::new(dir))?;
    let c = football::fit::fit(&facts, 2023, version.clone());
    println!("{}", serde_json::to_string_pretty(&c.backtest).map_err(|e| e.to_string())?);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("coefficients/football.json");
    let text = serde_json::to_string_pretty(&football::coefficients::rounded(&c)).map_err(|e| e.to_string())?;
    std::fs::write(&out, text + "\n").map_err(|e| e.to_string())
}
